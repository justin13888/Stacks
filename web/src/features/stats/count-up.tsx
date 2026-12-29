import { animate } from "motion/react";
import { useEffect, useState } from "react";
import { usePrefersReducedMotion } from "@/lib/motion";

/** The smallest value that counts up; a smaller one is simply shown. */
export const COUNT_UP_MIN = 100;

/**
 * A whole number that counts up to `value` when it appears or changes, in
 * whole steps. Below `COUNT_UP_MIN`, or with reduced motion, it is simply the
 * number.
 */
export function CountUp({
  value,
  format = (n) => n.toLocaleString(),
  durationSeconds = 0.9,
}: {
  value: number;
  format?: (n: number) => string;
  durationSeconds?: number;
}) {
  const reduced = usePrefersReducedMotion();
  const animated = !reduced && value >= COUNT_UP_MIN;
  const [shown, setShown] = useState(0);
  useEffect(() => {
    if (!animated) {
      // The next big value counts up from 0, not from the last one animated.
      setShown(0);
      return;
    }
    const controls = animate(0, value, {
      duration: durationSeconds,
      ease: [0.22, 1, 0.36, 1],
      onUpdate: (n) => setShown(Math.round(n)),
    });
    return () => controls.stop();
  }, [value, animated, durationSeconds]);
  // Assistive technology reads the final figure, not the animation.
  return (
    <>
      <span aria-hidden>{format(animated ? shown : value)}</span>
      <span className="sr-only">{format(value)}</span>
    </>
  );
}
