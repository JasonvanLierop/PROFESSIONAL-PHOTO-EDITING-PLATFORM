//! JavaScript's number functions as V8 computes them, where Rust's differ in the last bit or in
//! rounding. The web app's renderer is the specification, so the port uses these wherever the
//! difference would change a result.

/// `Math.hypot` as V8 computes it (scaled, Kahan-compensated sum), so distances round exactly as
/// in the web app; `f64::hypot` can differ in the last bit.
pub(crate) fn js_hypot(values: &[f64]) -> f64 {
    let max = values.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if max == 0.0 {
        return 0.0;
    }
    let (mut sum, mut compensation) = (0.0f64, 0.0f64);
    for v in values {
        let n = v.abs() / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

/// `Math.round`: the nearest integer, halves rounded up (towards +∞). `f64::round` rounds halves
/// away from zero, and `(x + 0.5).floor()` is wrong just below one half.
pub(crate) fn js_round(x: f64) -> f64 {
    let up = x.ceil();
    if up - 0.5 > x {
        up - 1.0
    } else {
        up
    }
}

// `js_cos_sin` and its helpers translate fdlibm (k_sin.c, k_cos.c, e_rem_pio2.c), which V8 uses
// unchanged for these functions. fdlibm's notice:
//
//   Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
//
//   Developed at SunSoft, a Sun Microsystems, Inc. business.
//   Permission to use, copy, modify, and distribute this
//   software is freely granted, provided that this notice
//   is preserved.

/// `Math.cos` and `Math.sin` of an angle in 0..=2π, as V8 computes them: fdlibm's kernels and
/// argument reduction (V8's src/base/ieee754.cc). The system's libm differs from them in the last
/// bit for about one angle in sixteen.
pub(crate) fn js_cos_sin(x: f64) -> (f64, f64) {
    debug_assert!((0.0..=std::f64::consts::TAU).contains(&x), "{x} is outside 0..=2π");
    if high_word(x) <= 0x3FE9_21FB {
        // |x| ≲ π/4: no reduction.
        return (kernel_cos(x, 0.0), kernel_sin(x, 0.0, false));
    }
    let (n, y0, y1) = rem_pio2(x);
    let (cos, sin) = (kernel_cos(y0, y1), kernel_sin(y0, y1, true));
    match n & 3 {
        0 => (cos, sin),
        1 => (-sin, cos),
        2 => (-cos, -sin),
        _ => (sin, -cos),
    }
}

/// The high 32 bits of a double without its sign (fdlibm's `GET_HIGH_WORD(ix, x); ix &= 0x7FFFFFFF`).
fn high_word(x: f64) -> u32 {
    (x.to_bits() >> 32) as u32 & 0x7FFF_FFFF
}

/// fdlibm's `__kernel_sin`: sin(x + y) for |x| ≤ π/4, where y is the tail of x (`tail`: y is used).
fn kernel_sin(x: f64, y: f64, tail: bool) -> f64 {
    const S1: f64 = f64::from_bits(0xBFC5_5555_5555_5549);
    const S2: f64 = f64::from_bits(0x3F81_1111_1110_F8A6);
    const S3: f64 = f64::from_bits(0xBF2A_01A0_19C1_61D5);
    const S4: f64 = f64::from_bits(0x3EC7_1DE3_57B1_FE7D);
    const S5: f64 = f64::from_bits(0xBE5A_E5E6_8A2B_9CEB);
    const S6: f64 = f64::from_bits(0x3DE5_D93A_5ACF_D57C);
    if high_word(x) < 0x3E40_0000 {
        // |x| < 2^-27
        return x;
    }
    let z = x * x;
    let v = z * x;
    let r = S2 + z * (S3 + z * (S4 + z * (S5 + z * S6)));
    if tail {
        x - ((z * (0.5 * y - v * r) - y) - v * S1)
    } else {
        x + v * (S1 + z * r)
    }
}

/// fdlibm's `__kernel_cos`: cos(x + y) for |x| ≤ π/4, where y is the tail of x.
fn kernel_cos(x: f64, y: f64) -> f64 {
    const C1: f64 = f64::from_bits(0x3FA5_5555_5555_554C);
    const C2: f64 = f64::from_bits(0xBF56_C16C_16C1_5177);
    const C3: f64 = f64::from_bits(0x3EFA_01A0_19CB_1590);
    const C4: f64 = f64::from_bits(0xBE92_7E4F_809C_52AD);
    const C5: f64 = f64::from_bits(0x3E21_EE9E_BDB4_B1C4);
    const C6: f64 = f64::from_bits(0xBDA8_FAE9_BE88_38D4);
    let ix = high_word(x);
    if ix < 0x3E40_0000 {
        // |x| < 2^-27
        return 1.0;
    }
    let z = x * x;
    let r = z * (C1 + z * (C2 + z * (C3 + z * (C4 + z * (C5 + z * C6)))));
    if ix < 0x3FD3_3333 {
        // |x| < 0.3
        return 1.0 - (0.5 * z - (z * r - x * y));
    }
    // x/4 with the low word cleared, or 0.28125 above 0.78125.
    let qx = if ix > 0x3FE9_0000 { 0.28125 } else { f64::from_bits(((ix - 0x0020_0000) as u64) << 32) };
    let iz = 0.5 * z - qx;
    let a = 1.0 - qx;
    a - (iz - (z * r - x * y))
}

/// fdlibm's `__ieee754_rem_pio2` for π/4 < x ≤ 2π: x = n·π/2 + y0 + y1, |y0 + y1| ≤ π/4.
fn rem_pio2(x: f64) -> (i32, f64, f64) {
    const INVPIO2: f64 = f64::from_bits(0x3FE4_5F30_6DC9_C883);
    const PIO2_1: f64 = f64::from_bits(0x3FF9_21FB_5440_0000);
    const PIO2_1T: f64 = f64::from_bits(0x3DD0_B461_1A62_6331);
    const PIO2_2: f64 = f64::from_bits(0x3DD0_B461_1A60_0000);
    const PIO2_2T: f64 = f64::from_bits(0x3BA3_198A_2E03_7073);
    const PIO2_3: f64 = f64::from_bits(0x3BA3_198A_2E00_0000);
    const PIO2_3T: f64 = f64::from_bits(0x397B_839A_2520_49C1);
    /// High words of n·π/2 for n = 1..=4 (the start of fdlibm's `npio2_hw`).
    const NPIO2_HW: [u32; 4] = [0x3FF9_21FB, 0x4009_21FB, 0x4012_D97C, 0x4019_21FB];
    let ix = high_word(x);
    if ix < 0x4002_D97C {
        // x < 3π/4: n = 1.
        let z = x - PIO2_1;
        return if ix != 0x3FF9_21FB {
            let y0 = z - PIO2_1T;
            (1, y0, (z - y0) - PIO2_1T)
        } else {
            // Near π/2: more bits of π.
            let z = z - PIO2_2;
            let y0 = z - PIO2_2T;
            (1, y0, (z - y0) - PIO2_2T)
        };
    }
    let n = (x * INVPIO2 + 0.5) as i32;
    let f = n as f64;
    let mut r = x - f * PIO2_1;
    let mut w = f * PIO2_1T;
    let mut y0 = r - w;
    if ix == NPIO2_HW[(n - 1) as usize] {
        // Possible cancellation: a second (and third) round with more bits of π.
        let j = (ix >> 20) as i32;
        let lost = |y: f64| j - ((high_word(y) >> 20) & 0x7FF) as i32;
        if lost(y0) > 16 {
            let t = r;
            w = f * PIO2_2;
            r = t - w;
            w = f * PIO2_2T - ((t - r) - w);
            y0 = r - w;
            if lost(y0) > 49 {
                let t = r;
                w = f * PIO2_3;
                r = t - w;
                w = f * PIO2_3T - ((t - r) - w);
                y0 = r - w;
            }
        }
    }
    (n, y0, (r - y0) - w)
}

/// `String(v)` (`Number::toString`) for a finite number: the shortest digits that read back as
/// `v`, the nearest of those (halves to even), in the ECMAScript layout ("0.25", "1e-7",
/// "123", "1.5e+21").
pub(crate) fn js_number_string(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v < 0.0 {
        return format!("-{}", js_number_string(-v));
    }
    // Rust's `{:e}` has the shortest digits; when two are equally near it picks the upper one,
    // JavaScript the even one, which correctly rounded formatting to that length gives.
    let shortest = format!("{v:e}");
    let length = shortest.bytes().take_while(|&b| b != b'e').filter(u8::is_ascii_digit).count();
    let nearest = format!("{v:.*e}", length - 1);
    let chosen = if nearest.parse::<f64>() == Ok(v) { nearest } else { shortest };
    let (mantissa, exponent) = chosen.split_once('e').expect("`{:e}` writes an exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i32;
    // The decimal point comes after n digits.
    let n = exponent.parse::<i32>().expect("`{:e}` writes an integer exponent") + 1;
    if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(-n as usize))
    } else {
        let sign = if n > 0 { '+' } else { '-' };
        let fraction = if k > 1 { format!(".{}", &digits[1..]) } else { String::new() };
        format!("{}{fraction}e{sign}{}", &digits[..1], (n - 1).abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypot_matches_v8() {
        assert_eq!(js_hypot(&[3.0, 4.0]), 5.0);
        assert_eq!(js_hypot(&[0.0, -0.0, 0.0]), 0.0);
        assert_eq!(js_hypot(&[-2.0, 3.0, 6.0]), 7.0);
    }

    #[test]
    fn round_takes_halves_up() {
        assert_eq!([2.5, -2.5, -2.6, 0.49999999999999994, -0.5].map(js_round), [3.0, -2.0, -3.0, 0.0, -0.0]);
    }

    #[test]
    fn cos_and_sin_match_v8() {
        // Bit patterns from node 22 (V8 12.4): angles where the system libm gives other values.
        let cases = [
            (33.0 / 96.0, 0xBFE1_C73B_39AE_68C6, 0x3FEA_9B66_290E_A1A4),
            (59.0 / 96.0, 0xBFE8_0F12_5B1E_8028, 0xBFE5_195C_6513_7F0C),
            (64.0 / 96.0, 0xBFE0_0000_0000_0004, 0xBFEB_B67A_E858_4CA9),
        ];
        for (turns, cos, sin) in cases {
            let (c, s) = js_cos_sin(turns * std::f64::consts::PI * 2.0);
            assert_eq!((c.to_bits(), s.to_bits()), (cos, sin), "{turns} turns");
        }
        // Elsewhere both are within a unit in the last place of the exact value.
        for k in 0..=1000 {
            let x = k as f64 / 1000.0 * std::f64::consts::TAU;
            let (c, s) = js_cos_sin(x);
            assert!((c - x.cos()).abs() <= 2.3e-16 && (s - x.sin()).abs() <= 2.3e-16, "{x}");
        }
    }

    #[test]
    fn numbers_print_as_in_javascript() {
        let cases = [
            (0.3, "0.3"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (1e-6, "0.000001"),
            (0.000001234, "0.000001234"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (123456789012345680000.0, "123456789012345680000"),
            (1234.5678, "1234.5678"),
            (1.0, "1"),
            (-0.0, "0"),
            (-2.5, "-2.5"),
            // Two shortest candidates equally near: JavaScript takes the even one.
            (0.24332046508789062, "0.24332046508789062"),
            (617617435287684.2, "617617435287684.2"),
        ];
        for (v, s) in cases {
            assert_eq!(js_number_string(v), s);
        }
    }
}
