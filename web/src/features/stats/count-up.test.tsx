// What a count-up shows on its way to the figure. Its accessible text and
// reduced motion are covered with the page, in stats-page.test.tsx.

import { render, waitFor } from "@testing-library/react";
import { describe, expect, test } from "vitest";
import { COUNT_UP_MIN, CountUp } from "./count-up";

describe("count-up", () => {
  test("counts up to a big value in whole numbers only", async () => {
    const shown: number[] = [];
    const { container } = render(
      <CountUp
        value={COUNT_UP_MIN}
        durationSeconds={0.2}
        format={(n) => {
          shown.push(n);
          return `${n} days`;
        }}
      />,
    );
    const visible = container.querySelector("[aria-hidden]");
    expect(visible).toHaveTextContent(/^0 days$/);
    await waitFor(() =>
      expect(visible).toHaveTextContent(`${COUNT_UP_MIN} days`),
    );
    // It passed through values on the way, none of them a fraction.
    expect(shown.some((n) => n > 0 && n < COUNT_UP_MIN)).toBe(true);
    expect(shown.filter((n) => !Number.isInteger(n))).toEqual([]);
  });

  test("shows a small value at once, without counting", async () => {
    const small = COUNT_UP_MIN - 1;
    const shown: number[] = [];
    const count = (value: number) => (
      <CountUp
        value={value}
        durationSeconds={0.05}
        format={(n) => {
          shown.push(n);
          return `${n} days`;
        }}
      />
    );
    const { container, rerender } = render(count(small));
    const visible = container.querySelector("[aria-hidden]");
    expect(visible).toHaveTextContent(`${small} days`);
    // Longer than the animation would take: nothing else was ever shown.
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(new Set(shown)).toEqual(new Set([small]));
    // Another year's small figure replaces it at once too.
    rerender(count(1));
    expect(visible).toHaveTextContent(/^1 days$/);
  });

  test("counts up from zero again after a small value", async () => {
    let shown: number[] = [];
    const count = (value: number) => (
      <CountUp
        value={value}
        durationSeconds={0.05}
        format={(n) => {
          shown.push(n);
          return `${n} days`;
        }}
      />
    );
    const { container, rerender } = render(count(500));
    const visible = container.querySelector("[aria-hidden]");
    await waitFor(() => expect(visible).toHaveTextContent(/^500 days$/));
    rerender(count(5));
    expect(visible).toHaveTextContent(/^5 days$/);
    shown = [];
    rerender(count(800));
    // The figure from before the small one is not shown again.
    expect(shown[0]).toBe(0);
    expect(visible).toHaveTextContent(/^0 days$/);
    await waitFor(() => expect(visible).toHaveTextContent(/^800 days$/));
  });
});
