import type { ColorLabel, Photo } from "@/modules/catalog";
import { Icon } from "../ui/Icon";

export const LABEL_COLORS: Record<Exclude<ColorLabel, null>, string> = {
  red: "bg-label-red",
  yellow: "bg-label-yellow",
  green: "bg-label-green",
  blue: "bg-label-blue",
  purple: "bg-label-purple",
};

/** Read-only star rating display. */
export function Stars({
  rating,
  size = 10,
}: {
  rating: number;
  size?: number;
}) {
  if (rating <= 0) return null;
  return (
    <span
      className="inline-flex text-warn"
      aria-label={`${rating} star${rating === 1 ? "" : "s"}`}
    >
      {Array.from({ length: rating }, (_, i) => (
        <Icon key={i} name="star" size={size} filled />
      ))}
    </span>
  );
}

/** Interactive 0–5 star rating; clicking the current rating clears it. */
export function RatingInput({
  rating,
  onChange,
}: {
  rating: number;
  onChange(rating: number): void;
}) {
  return (
    <span className="inline-flex" role="radiogroup" aria-label="Rating">
      {[1, 2, 3, 4, 5].map((n) => (
        <button
          key={n}
          type="button"
          role="radio"
          aria-checked={rating === n}
          aria-label={`${n} star${n === 1 ? "" : "s"}`}
          className={`p-0.5 pointer-coarse:p-2.5 ${n <= rating ? "text-warn" : "text-faint hover:text-dim"}`}
          onClick={() => onChange(rating === n ? 0 : n)}
        >
          <Icon name="star" size={14} filled={n <= rating} />
        </button>
      ))}
    </span>
  );
}

/** Small overlay badges: flag, favourite, colour label, virtual copy, stack, edited. */
export function PhotoBadges({
  photo,
  edited,
  stackSize,
}: {
  photo: Photo;
  edited?: boolean;
  stackSize?: number;
}) {
  return (
    <>
      {photo.flag === "pick" && (
        <Badge label="Picked">
          <Icon name="flag" size={12} className="text-text" filled />
        </Badge>
      )}
      {photo.flag === "reject" && (
        <Badge label="Rejected">
          <Icon name="reject" size={12} className="text-danger" />
        </Badge>
      )}
      {photo.favorite && (
        <Badge label="Favorite">
          <Icon name="heart" size={12} className="text-danger" filled />
        </Badge>
      )}
      {photo.virtualCopyOf && (
        <Badge label="Virtual copy">
          <span className="rounded bg-black/50 px-1 text-[10px]">VC</span>
        </Badge>
      )}
      {stackSize && stackSize > 1 ? (
        <Badge label={`Stack of ${stackSize}`}>
          <span className="inline-flex items-center gap-0.5 rounded bg-black/50 px-1 text-[10px]">
            <Icon name="stack" size={10} />
            {stackSize}
          </span>
        </Badge>
      ) : null}
      {edited && (
        <Badge label="Edited">
          <Icon name="sliders" size={12} className="text-accent" />
        </Badge>
      )}
    </>
  );
}

/** Gives an icon badge an accessible name and a tooltip. */
function Badge({
  label,
  children,
}: {
  label: string;
  children: React.ReactNode;
}) {
  return (
    <span role="img" aria-label={label} title={label} className="inline-flex">
      {children}
    </span>
  );
}
