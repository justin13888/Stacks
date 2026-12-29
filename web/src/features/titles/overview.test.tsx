// The synopsis on the title page: AniList's inline HTML is formatted from an
// allow-list, and everything else a provider writes stays text.

import { screen } from "@testing-library/react";
import { describe, expect, test } from "vitest";
import { fakeApi, makeTitle } from "@/test/fake-api";
import { renderApp } from "@/test/utils";

/** The synopsis paragraph of a title whose overview is `overview`. */
async function renderOverview(overview: string) {
  const anime = makeTitle({
    ref: "anilist:show:1",
    title: "Cowboy Bebop",
    category: "anime",
    overview: `Synopsis: ${overview}`,
  });
  fakeApi({ titles: [anime] });
  renderApp(`/titles/${anime.ref}`);
  return screen.findByText(/^Synopsis:/, { selector: "p" });
}

describe("synopsis", () => {
  test.each([
    ["line breaks", "a<br><BR />b<br/>c", "a<br><br>b<br>c"],
    ["italic", "<i>a</i> <EM>b</EM>", "<em>a</em> <em>b</em>"],
    [
      "bold",
      "<b>a</b> <strong>b</strong>",
      "<strong>a</strong> <strong>b</strong>",
    ],
    [
      "nested tags",
      "<i>a <b>b</b></i>",
      "<em>a </em><em><strong>b</strong></em>",
    ],
    ["an unclosed tag", "a <i>b<br>c", "a <em>b</em><br><em>c</em>"],
    ["a stray closing tag", "a</i> <i>b</i>", "a <em>b</em>"],
    ["character references", "it&rsquo;s &#39;ok&#x27;", "it’s 'ok'"],
    [
      "whitespace references",
      "a&#10;b&#13;c&#32;d&Tab;e&NewLine;f",
      "a\nb\rc d\te\nf",
    ],
    ["plain text", "1 < 2 & 3 > 2", "1 &lt; 2 &amp; 3 &gt; 2"],
  ])("renders %s", async (_, overview, html) => {
    const synopsis = await renderOverview(overview);
    expect(synopsis.innerHTML).toBe(`Synopsis: ${html}`);
  });

  test("other markup stays text, and attributes are dropped", async () => {
    const inert =
      '<script>alert(1)</script><img src=x onerror="alert(1)"><a href="javascript:alert(1)">x</a>';
    const synopsis = await renderOverview(
      `${inert}&lt;script&gt;&lt;i&gt;<b onclick="alert(1)" style="color:red">bold</b>`,
    );
    expect(synopsis).toHaveTextContent(`Synopsis: ${inert}<script><i>bold`);
    expect([...synopsis.querySelectorAll("*")].map((e) => e.outerHTML)).toEqual(
      ["<strong>bold</strong>"],
    );
  });
});
