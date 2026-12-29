import { UserRound } from "lucide-react";
import { type ReactNode, useState } from "react";
import type { CreditedPerson, TitleDetail } from "@/api/schemas";
import { Button } from "@/components/ui/button";

/** How many cast members show before the rest are asked for. */
export const CAST_SHOWN = 8;

/** The studios of an AniList title, or the companies behind a TMDB one. */
export function Companies({ title }: { title: TitleDetail }) {
  if (title.companies.length === 0) return null;
  const studios = title.companies.length === 1 ? "Studio" : "Studios";
  const label = title.ref.startsWith("anilist:") ? studios : "Production";
  return (
    <p className="text-sm text-fg-muted">
      {label}: <span className="text-fg">{title.companies.join(", ")}</span>
    </p>
  );
}

/** Who made the title. One whose provider named nobody shows nothing. */
export function Credits({ title }: { title: TitleDetail }) {
  const [showAll, setShowAll] = useState(false);
  const { cast, crew } = title;
  if (cast.length === 0 && crew.length === 0) return null;
  return (
    <section aria-labelledby="credits-heading" className="flex flex-col gap-4">
      <h2
        id="credits-heading"
        className="font-display text-lg font-semibold text-fg"
      >
        Cast and crew
      </h2>
      <People label="Cast" people={showAll ? cast : cast.slice(0, CAST_SHOWN)}>
        {cast.length > CAST_SHOWN && (
          <Button
            size="sm"
            variant="ghost"
            className="self-start"
            aria-expanded={showAll}
            onClick={() => setShowAll(!showAll)}
          >
            {showAll ? "Show fewer" : `Show all ${cast.length} cast members`}
          </Button>
        )}
      </People>
      <People label="Crew" people={crew} />
    </section>
  );
}

function People({
  label,
  people,
  children,
}: {
  label: string;
  people: CreditedPerson[];
  children?: ReactNode;
}) {
  if (people.length === 0) return null;
  return (
    <div className="flex flex-col gap-2">
      <h3 className="text-sm font-medium text-fg-muted">{label}</h3>
      <ul
        aria-label={label}
        className="grid gap-x-4 gap-y-3 sm:grid-cols-2 lg:grid-cols-4"
      >
        {people.map((person) => (
          // Two people may share a name, but hardly a name and their roles.
          <li
            key={`${person.name}: ${person.roles.join(", ")}`}
            className="flex min-w-0 items-center gap-3"
          >
            <Photo src={person.photo_url} />
            <div className="min-w-0 text-sm">
              <p className="font-medium text-fg">{person.name}</p>
              {person.roles.length > 0 && (
                <p className="text-fg-muted">{person.roles.join(", ")}</p>
              )}
            </div>
          </li>
        ))}
      </ul>
      {children}
    </div>
  );
}

/** A person's photo; the name beside it is its text. */
function Photo({ src }: { src: string | null | undefined }) {
  const [failed, setFailed] = useState(false);
  return (
    <span className="flex size-12 shrink-0 items-center justify-center overflow-hidden rounded-full bg-surface-sunken">
      {src && !failed ? (
        <img
          src={src}
          alt=""
          loading="lazy"
          decoding="async"
          onError={() => setFailed(true)}
          className="size-full object-cover"
        />
      ) : (
        <UserRound aria-hidden className="size-5 text-fg-muted" />
      )}
    </span>
  );
}
