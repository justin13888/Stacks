import { type ClipboardEvent, useId, useState } from "react";
import { pastedFile } from "./clipboard";

/**
 * The box a MyDramaList page is pasted into. `onChange` gets what was pasted
 * as the file to upload, or `null` while the box is empty.
 */
export function PasteList({
  onChange,
}: {
  onChange: (file: File | null) => void;
}) {
  const id = useId();
  const [text, setText] = useState("");
  // What the browser copied beside the text, for the ids in its links.
  const [html, setHtml] = useState("");

  function change(next: string, copied: string) {
    setText(next);
    setHtml(next.trim() ? copied : "");
    onChange(next.trim() ? pastedFile(next, copied) : null);
  }

  function paste(event: ClipboardEvent<HTMLTextAreaElement>) {
    const box = event.currentTarget;
    const pasted = event.clipboardData.getData("text/plain");
    if (!pasted) return;
    event.preventDefault();
    const before = text.slice(0, box.selectionStart);
    const after = text.slice(box.selectionEnd);
    // Pasted over everything, it is a new copy.
    const kept = (before + after).trim() ? html : "";
    change(
      before + pasted + after,
      kept + event.clipboardData.getData("text/html"),
    );
  }

  return (
    <div className="flex flex-col gap-2">
      <ol className="ml-5 list-decimal text-sm text-fg-muted">
        <li>
          Open your list at mydramalist.com/dramalist/ followed by your
          username, and scroll down until all of it has loaded.
        </li>
        <li>Select the whole page (Ctrl+A or ⌘A) and copy it.</li>
        <li>Paste it below, or choose a text file you saved it to.</li>
      </ol>
      <label htmlFor={id} className="text-sm font-medium text-fg">
        Your copied list
      </label>
      <textarea
        id={id}
        rows={8}
        value={text}
        spellCheck={false}
        onPaste={paste}
        onChange={(event) => change(event.target.value, html)}
        className="w-full rounded-md border border-line bg-surface p-3 font-mono text-xs text-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
      />
    </div>
  );
}
