import { keepPreviousData } from "@tanstack/react-query";
import { useState } from "react";
import { useSearchTitles } from "@/api/catalog/catalog";
import type { TitleSummary } from "@/api/schemas";
import { CATEGORY_NAMES } from "@/components/search/categories";
import { SEARCH_DEBOUNCE_MS } from "@/components/search/command-palette";
import { Combobox } from "@/components/ui/combobox";
import { Poster } from "@/components/ui/poster";
import { displayTitle, usePreferences } from "@/features/titles/preferences";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { cn } from "@/lib/cn";

/** The palette's title search, as a field that picks one title. */
export function TitleSearch({
  label,
  initial,
  onSelect,
}: {
  label: string;
  initial: string;
  onSelect: (title: TitleSummary) => void;
}) {
  const { title_language } = usePreferences();
  const [text, setText] = useState(initial);
  const q = useDebouncedValue(text.trim(), SEARCH_DEBOUNCE_MS);
  const search = useSearchTitles(
    { q },
    { query: { enabled: q.length > 0, placeholderData: keepPreviousData } },
  );
  const items = q.length > 0 ? (search.data?.items ?? []) : [];
  let status: React.ReactNode = null;
  if (q.length === 0) status = "Type a title to search.";
  else if (search.isPending) status = "Searching…";
  else if (search.isError) status = "Search failed. Try again.";
  else if (items.length === 0) status = "No titles found.";
  return (
    <Combobox
      label={label}
      hideLabel
      placeholder="Search titles"
      inputValue={text}
      onInputValueChange={setText}
      items={items}
      getKey={(title) => title.ref}
      getLabel={(title) => displayTitle(title, title_language)}
      onSelect={onSelect}
      className="max-h-80 rounded-md border border-line"
      status={<p className="px-3 py-2 text-sm text-fg-muted">{status}</p>}
      renderItem={(title, { active }) => {
        const name = displayTitle(title, title_language);
        return (
          <span
            className={cn(
              "flex items-center gap-3 px-3 py-2",
              active && "bg-accent-soft",
            )}
          >
            <Poster src={title.poster_url} title={name} size="xs" />
            <span className="flex min-w-0 flex-col">
              <span className="truncate text-sm text-fg">{name}</span>
              <span className="text-xs text-fg-muted">
                {[title.year, CATEGORY_NAMES[title.category]]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
            </span>
          </span>
        );
      }}
    />
  );
}
