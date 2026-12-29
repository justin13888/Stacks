// Who made a title, on its page: the cast, the crew, and the companies.

import { fireEvent, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type { CreditedPerson, TitleDetail } from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { fakeApi, makeTitle } from "@/test/fake-api";
import { renderApp } from "@/test/utils";
import { CAST_SHOWN } from "./credits";

function person(name: string, ...roles: string[]): CreditedPerson {
  return { name, roles, photo_url: null };
}

async function openTitle(overrides: Partial<TitleDetail>) {
  const title = makeTitle({
    ref: "tmdb:movie:550",
    title: "Fight Club",
    kind: "movie",
    category: "movie",
    ...overrides,
  });
  fakeApi({ titles: [title] });
  const view = renderApp(`/titles/${title.ref}`);
  await screen.findByRole("heading", { level: 1, name: title.title });
  return view;
}

describe("credits", () => {
  test("names the cast, the crew and the production companies", async () => {
    const { container } = await openTitle({
      companies: ["Regency Enterprises", "Fox 2000 Pictures"],
      cast: [
        {
          ...person("Edward Norton", "Narrator"),
          photo_url: "https://img.example.test/norton.jpg",
        },
        person("Brad Pitt", "Tyler Durden", "Himself"),
      ],
      crew: [person("David Fincher", "Director"), person("A Friend")],
    });

    const cast = screen.getByRole("list", { name: "Cast" });
    const [norton, pitt] = within(cast).getAllByRole("listitem");
    expect(norton).toHaveTextContent("Edward NortonNarrator");
    expect(pitt).toHaveTextContent("Brad PittTyler Durden, Himself");
    const crew = screen.getByRole("list", { name: "Crew" });
    expect(within(crew).getAllByRole("listitem")[0]).toHaveTextContent(
      "David FincherDirector",
    );
    expect(
      screen.getByText("Regency Enterprises, Fox 2000 Pictures").parentElement,
    ).toHaveTextContent(/^Production: /);
    expect(screen.queryByRole("button", { name: /cast members/ })).toBeNull();
    await expectNoSeriousA11yViolations(container);

    // A photo that does not load gives way to the placeholder.
    const photo = norton?.querySelector("img");
    expect(photo).toHaveAttribute("src", "https://img.example.test/norton.jpg");
    fireEvent.error(photo as HTMLImageElement);
    expect(norton?.querySelector("img")).toBeNull();
  });

  test("an AniList title names its studio", async () => {
    await openTitle({
      ref: "anilist:show:154587",
      title: "Frieren",
      kind: "show",
      category: "anime",
      companies: ["MADHOUSE"],
    });
    expect(screen.getByText("MADHOUSE").parentElement).toHaveTextContent(
      "Studio: MADHOUSE",
    );
  });

  test("a long cast is cut short until the rest is asked for", async () => {
    const cast = Array.from({ length: CAST_SHOWN + 3 }, (_, i) =>
      person(`Actor ${i + 1}`),
    );
    await openTitle({ cast });
    const list = screen.getByRole("list", { name: "Cast" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(CAST_SHOWN);

    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", {
        name: `Show all ${cast.length} cast members`,
      }),
    );
    expect(within(list).getAllByRole("listitem")).toHaveLength(cast.length);
    await user.click(screen.getByRole("button", { name: "Show fewer" }));
    expect(within(list).getAllByRole("listitem")).toHaveLength(CAST_SHOWN);
  });

  test("a title nobody is credited on leaves no empty section", async () => {
    await openTitle({});
    expect(
      screen.queryByRole("heading", { name: "Cast and crew" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/^(Production|Studio):/)).toBeNull();
  });
});
