import { Fragment, type ReactNode } from "react";

/**
 * The only tags a synopsis may format with. AniList writes these in its
 * descriptions; any attributes they carry are dropped.
 */
const TAG = /<(\/?)(br|i|em|b|strong)(?:\s[^<>]*)?\/?>/gi;

const ENTITY = /&(?:#\d+|#x[\da-f]+|[a-z][\da-z]*);/gi;

/**
 * `&rsquo;` as `’`. The result is only ever used as text. The parser drops
 * whitespace that starts a body, so each reference is read after an `x`.
 */
function decodeEntities(text: string): string {
  return text.replace(ENTITY, (entity) =>
    new DOMParser()
      .parseFromString(`x${entity}`, "text/html")
      .body.textContent.slice(1),
  );
}

/**
 * A synopsis as React nodes: line breaks, italic and bold are rendered, and
 * every other tag stays visible as text. Providers' text is never used as
 * HTML. Tags may be unclosed or overlap, so each run of text is wrapped by
 * what is open around it.
 */
function formatOverview(overview: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  const open = { italic: 0, bold: 0 };
  let end = 0;

  const pushText = (from: number, to?: number) => {
    let node: ReactNode = decodeEntities(overview.slice(from, to));
    if (!node) return;
    if (open.bold) node = <strong>{node}</strong>;
    if (open.italic) node = <em>{node}</em>;
    nodes.push(<Fragment key={`text-${from}`}>{node}</Fragment>);
  };

  for (const match of overview.matchAll(TAG)) {
    pushText(end, match.index);
    end = match.index + match[0].length;
    const name = match[2]?.toLowerCase();
    if (name === "br") {
      nodes.push(<br key={`br-${match.index}`} />);
      continue;
    }
    const style = name === "i" || name === "em" ? "italic" : "bold";
    open[style] = Math.max(0, open[style] + (match[1] ? -1 : 1));
  }
  pushText(end);
  return nodes;
}

/** A title's synopsis, with the inline formatting its provider wrote. */
export function Overview({ text }: { text: string }) {
  return (
    <p className="max-w-prose text-sm leading-relaxed text-fg">
      {formatOverview(text)}
    </p>
  );
}
