import { describe, expect, test } from "vitest";
import { numbersLabel, remaining } from "./resume";

const MINUTE = 60_000;

describe("what is left of a title", () => {
  test.each([
    [97 * MINUTE, 120 * MINUTE, "23 min left"],
    [30 * MINUTE, 120 * MINUTE, "1h 30m left"],
    // A started minute counts, and there is always one.
    [97 * MINUTE + 1, 120 * MINUTE, "23 min left"],
    [120 * MINUTE, 120 * MINUTE, "1 min left"],
    [10 * MINUTE + 59_000, null, "10 min in"],
    [0, undefined, "0 min in"],
  ])("%d of %s is %s", (position_ms, duration_ms, text) => {
    expect(remaining({ position_ms, duration_ms })).toBe(text);
  });

  test("a movie has no numbers, and the first special does", () => {
    expect(numbersLabel({ season: null, episode: null })).toBeNull();
    expect(numbersLabel({ season: 0, episode: 1 })).toBe("Special 1");
    expect(numbersLabel({ season: 2, episode: 5 })).toBe("S2E5");
  });
});
