// A copied MyDramaList page as the file `createImport` reads.

/**
 * The text that was pasted, with the links of the HTML the browser put beside
 * it: they carry the titles' MyDramaList ids. Only the links are sent, because
 * a browser writes each element's styles into the rest and a long list would
 * be many megabytes.
 */
export function pastedFile(text: string, html: string): File {
  const links = linksOf(html);
  const contents = links ? JSON.stringify({ text, html: links }) : text;
  return new File([contents], "Pasted list", {
    type: links ? "application/json" : "text/plain",
  });
}

/** Every link in `html` with some text, as HTML holding nothing else. */
function linksOf(html: string): string {
  if (!html) return "";
  // Parsed as a document of its own: nothing in it loads or runs.
  const page = new DOMParser().parseFromString(html, "text/html");
  const links = document.implementation.createHTMLDocument("");
  for (const link of page.querySelectorAll("a[href]")) {
    const text = link.textContent?.trim();
    const href = link.getAttribute("href");
    if (!text || !href) continue;
    const copy = links.createElement("a");
    copy.setAttribute("href", href);
    copy.textContent = text;
    links.body.append(copy);
  }
  return links.body.innerHTML;
}
