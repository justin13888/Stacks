// Pasting a copied MyDramaList page into the wizard: what is uploaded for
// each way a browser and a user can give it.

import { fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { json, makeSession, mockApi, renderApp } from "@/test/utils";

const TEXT =
  "#\tTitle\n1\nQuiet Harbour\n\tCompleted \tSouth Korea\n© Copyright";
const HTML = `<html><body style="color: red"><script>boom()</script>
  <table><tr><td><a href="https://mydramalist.com/1-quiet-harbour"
  style="font: 12px x"><b>Quiet Harbour</b></a><a href="/x"><img src="y"></a>
  <a>nowhere</a></td></tr></table></body></html>`;

/** The wizard on MyDramaList, and the files it uploads. */
async function openBox() {
  const uploads: { source: unknown; name: string; contents: string }[] = [];
  mockApi(async (request, body) => {
    const path = new URL(request.url).pathname.replace(/^\/api\/v1/, "");
    if (path === "/sessions/current") return json(makeSession());
    if (path !== "/imports") return undefined;
    if (request.method === "GET") {
      return json({ items: [], next_cursor: null });
    }
    const form = body as FormData;
    const file = form.get("file") as File;
    uploads.push({
      source: form.get("source"),
      name: file.name,
      contents: await file.text(),
    });
    return json(
      {
        type: "about:blank",
        status: 422,
        title: "Unreadable import",
        detail: "the header is missing",
      },
      422,
      { "content-type": "application/problem+json" },
    );
  });
  const { container } = renderApp("/settings/import");
  await userEvent.click(
    await screen.findByRole(
      "radio",
      { name: /^MyDramaList/ },
      { timeout: 5000 },
    ),
  );
  const box = screen.getByRole("textbox", { name: "Your copied list" });
  return { box, container, uploads };
}

function paste(box: HTMLElement, text: string, html = "") {
  fireEvent.paste(box, {
    clipboardData: {
      getData: (type: string) => (type === "text/html" ? html : text),
    },
  });
}

const upload = () =>
  userEvent.click(screen.getByRole("button", { name: "Upload and match" }));

describe("pasting a list", () => {
  test("the text goes with the links of the HTML beside it", async () => {
    const { box, container, uploads } = await openBox();
    expect(
      screen.getByRole("button", { name: "Upload and match" }),
    ).toBeDisabled();
    paste(box, TEXT, HTML);
    expect(box).toHaveValue(TEXT);
    await expectNoSeriousA11yViolations(container);
    await upload();
    await waitFor(() => expect(uploads).toHaveLength(1));
    expect(uploads[0]?.source).toBe("mdl_paste");
    expect(uploads[0]?.name).toBe("Pasted list");
    // Neither the page's styles nor its scripts are sent.
    expect(JSON.parse(uploads[0]?.contents ?? "")).toEqual({
      text: TEXT,
      html: '<a href="https://mydramalist.com/1-quiet-harbour">Quiet Harbour</a>',
    });
    // What the server says is wrong with the copy is shown.
    expect(
      await screen.findByText(/the header is missing/),
    ).toBeInTheDocument();
  });

  test("plain text is sent as it is, and a new copy replaces the old", async () => {
    const { box, uploads } = await openBox();
    paste(box, "an older copy", HTML);
    (box as HTMLTextAreaElement).select();
    paste(box, TEXT);
    await upload();
    await waitFor(() => expect(uploads.map((u) => u.contents)).toEqual([TEXT]));
    await userEvent.clear(box);
    expect(
      screen.getByRole("button", { name: "Upload and match" }),
    ).toBeDisabled();
  });

  test("a file chosen after a paste is the one uploaded", async () => {
    const { box, uploads } = await openBox();
    paste(box, TEXT);
    await userEvent.upload(
      screen.getByLabelText("File"),
      new File(["saved"], "list.txt", { type: "text/plain" }),
    );
    expect(
      screen.getByRole("textbox", { name: "Your copied list" }),
    ).toHaveValue("");
    await upload();
    await waitFor(() =>
      expect(uploads.map((u) => [u.name, u.contents])).toEqual([
        ["list.txt", "saved"],
      ]),
    );
  });
});
