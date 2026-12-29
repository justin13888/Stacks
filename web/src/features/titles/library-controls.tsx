import { Heart, NotebookPen } from "lucide-react";
import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import type { LibraryEntryDetail, Status, TitleRef } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { inputClass } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { STATUS_LABELS } from "@/components/ui/status-badge";
import { cn } from "@/lib/cn";
import type { ScoreFormat } from "@/lib/score-format";
import { ScoreInput } from "./score-input";
import { useAddEntry, useUpdateEntry } from "./use-tracking";

export const STATUSES: readonly Status[] = [
  "planning",
  "watching",
  "completed",
  "paused",
  "dropped",
];

const STATUS_OPTIONS = STATUSES.map((value) => ({
  value,
  label: STATUS_LABELS[value],
}));

/** How long typing pauses before notes save themselves. */
export const NOTES_AUTOSAVE_MS = 800;

const NOTES_STATUS_LABELS = {
  idle: "",
  pending: "Editing…",
  saving: "Saving…",
  saved: "Saved",
  failed: "Not saved",
} as const;

/**
 * The entry's own settings: status, score, favourite and notes. A title not
 * in the library offers only "add with a status". `actions` ends the row.
 */
export function LibraryControls({
  titleRef,
  entry,
  scoreFormat,
  actions,
}: {
  titleRef: TitleRef;
  entry: LibraryEntryDetail | null;
  scoreFormat: ScoreFormat;
  actions?: ReactNode;
}) {
  const update = useUpdateEntry(titleRef);
  const add = useAddEntry(titleRef);

  if (!entry) {
    return (
      <section
        aria-label="Your library"
        className="flex flex-wrap items-end gap-3 border-t border-line pt-4"
      >
        <Select
          label="Add to library"
          value={undefined}
          placeholder="Choose a status…"
          options={STATUS_OPTIONS}
          onValueChange={(status) => add.mutate(status)}
          disabled={add.isPending}
          className="w-56"
        />
        {actions}
      </section>
    );
  }

  return (
    <section
      aria-label="Your library"
      className="flex flex-col gap-4 border-t border-line pt-4"
    >
      <div className="flex flex-wrap items-end gap-4">
        <Select
          label="Status"
          value={entry.status}
          options={STATUS_OPTIONS}
          onValueChange={(status) => {
            if (status !== entry.status) update.mutate({ status });
          }}
          className="w-44"
        />
        <ScoreInput
          score={entry.score}
          format={scoreFormat}
          onChange={(score) => update.mutate({ score })}
        />
        <Button
          variant="secondary"
          aria-pressed={entry.favourite}
          onClick={() => update.mutate({ favourite: !entry.favourite })}
        >
          <Heart
            aria-hidden
            className={cn(
              "size-4",
              entry.favourite && "fill-danger text-danger",
            )}
          />
          Favourite
        </Button>
        {actions}
      </div>
      <Notes
        notes={entry.notes ?? ""}
        onSave={(notes) =>
          update
            .mutateAsync({ notes: notes === "" ? null : notes })
            .then(() => undefined)
        }
      />
    </section>
  );
}

interface NotesProps {
  notes: string;
  onSave: (notes: string) => Promise<void>;
}

/**
 * The notes, or "Add a note" while there are none. Once shown, the editor
 * stays: clearing the text does not take the field away from its writer.
 */
function Notes({ notes, onSave }: NotesProps) {
  const [adding, setAdding] = useState(false);
  const [shown, setShown] = useState(notes !== "");
  if (notes !== "" && !shown) setShown(true);
  if (shown) {
    return <NotesEditor notes={notes} onSave={onSave} autoFocus={adding} />;
  }
  return (
    <Button
      variant="ghost"
      size="sm"
      onClick={() => {
        setAdding(true);
        setShown(true);
      }}
      className="self-start"
    >
      <NotebookPen aria-hidden className="size-4" />
      Add a note
    </Button>
  );
}

/**
 * Notes that save themselves: after a pause in typing, and when the field
 * loses focus. Only a change is saved, and only `notes` is sent. "Saved"
 * shows only once the server accepts the text; a failed save leaves the text
 * unsaved, so the next pause or blur sends it again.
 *
 * Saves go one at a time, because the server keeps whichever arrives last: a
 * change made while one is in flight waits for it, and only the latest such
 * change is sent after it.
 */
export function NotesEditor({
  notes,
  onSave,
  autoFocus = false,
}: NotesProps & {
  /** Puts the cursor in the field when it appears. */
  autoFocus?: boolean;
}) {
  const id = useId();
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (autoFocus) field.current?.focus();
  }, [autoFocus]);
  const [text, setText] = useState(notes);
  // The text the server last accepted (or that was loaded).
  const saved = useRef(notes);
  // The text in flight, if any, and the latest change waiting for it.
  const sending = useRef<string | undefined>(undefined);
  const waiting = useRef<string | undefined>(undefined);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const [status, setStatus] = useState<
    "idle" | "pending" | "saving" | "saved" | "failed"
  >("idle");

  function flush(value: string) {
    clearTimeout(timer.current);
    timer.current = undefined;
    if (sending.current !== undefined) {
      // Text equal to the save in flight needs nothing more sent after it.
      waiting.current = value === sending.current ? undefined : value;
      setStatus("saving");
      return;
    }
    if (value === saved.current) {
      setStatus((s) => (s === "pending" ? "idle" : s));
      return;
    }
    send(value);
  }

  function send(value: string) {
    sending.current = value;
    setStatus("saving");
    onSave(value)
      .then(
        () => {
          saved.current = value;
          return true;
        },
        () => false,
      )
      .then((accepted) => {
        sending.current = undefined;
        const next = waiting.current;
        waiting.current = undefined;
        if (next !== undefined && next !== saved.current) {
          send(next);
          return;
        }
        // A waiting change left unsent already matches the stored text.
        const stored = accepted || next !== undefined;
        setStatus((s) => (s === "saving" ? (stored ? "saved" : "failed") : s));
      });
  }

  // A pending save still happens when the page goes away.
  const latest = useRef({ text, flush });
  latest.current = { text, flush };
  useEffect(
    () => () => {
      if (latest.current && timer.current !== undefined) {
        latest.current.flush(latest.current.text);
      }
    },
    [],
  );

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center justify-between">
        <label htmlFor={id} className="text-sm font-medium text-fg">
          Notes
        </label>
        <span aria-live="polite" className="text-xs text-fg-subtle">
          {NOTES_STATUS_LABELS[status]}
        </span>
      </div>
      <textarea
        ref={field}
        id={id}
        value={text}
        rows={3}
        maxLength={10000}
        placeholder="Thoughts, where you left off, who recommended it…"
        onChange={(event) => {
          const value = event.target.value;
          setText(value);
          setStatus("pending");
          clearTimeout(timer.current);
          timer.current = setTimeout(() => flush(value), NOTES_AUTOSAVE_MS);
        }}
        onBlur={() => flush(text)}
        className={cn(inputClass, "h-auto min-h-20 py-2")}
      />
    </div>
  );
}
