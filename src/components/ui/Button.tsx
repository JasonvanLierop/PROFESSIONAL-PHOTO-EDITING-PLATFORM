import type { ButtonHTMLAttributes, ReactNode, Ref } from "react";
import { Icon, type IconName } from "./Icon";

type Variant = "default" | "primary" | "ghost" | "danger";

const VARIANTS: Record<Variant, string> = {
  default: "bg-panel-3 hover:bg-line-strong text-text border border-line",
  primary: "bg-accent-strong hover:bg-accent text-white border border-transparent",
  ghost: "bg-transparent hover:bg-panel-3 text-dim hover:text-text border border-transparent",
  danger: "bg-transparent hover:bg-danger/15 text-danger border border-danger/40",
};

export function Button({
  variant = "default",
  icon,
  children,
  className = "",
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant; icon?: IconName; children?: ReactNode }) {
  return (
    <button
      type="button"
      className={`inline-flex h-7 items-center justify-center gap-1.5 rounded px-2.5 text-xs pointer-coarse:h-10 pointer-coarse:px-3 font-medium transition-colors disabled:pointer-events-none disabled:opacity-40 ${VARIANTS[variant]} ${className}`}
      {...rest}
    >
      {icon && <Icon name={icon} size={14} />}
      {children}
    </button>
  );
}

/** Square icon-only button. `label` is required for accessibility and is shown as tooltip. */
export function IconButton({
  icon,
  label,
  active,
  size = 16,
  className = "",
  ref,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { icon: IconName; label: string; active?: boolean; size?: number; ref?: Ref<HTMLButtonElement> }) {
  return (
    <button
      ref={ref}
      type="button"
      aria-label={label}
      title={label}
      aria-pressed={active}
      className={`inline-flex h-7 w-7 shrink-0 pointer-coarse:h-10 pointer-coarse:w-10 items-center justify-center rounded transition-colors disabled:pointer-events-none disabled:opacity-40 ${
        active ? "bg-panel-3 text-accent" : "text-dim hover:bg-panel-3 hover:text-text"
      } ${className}`}
      {...rest}
    >
      <Icon name={icon} size={size} />
    </button>
  );
}
