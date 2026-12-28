// The request to connect that Beam sent the browser here with, kept in this
// tab until the user has decided, because signing in leaves the app. The code
// in it is worth nothing after ten minutes, or without the Beam session that
// asked for it (docs/peer-protocol.md, "Pairing").

import type { PairingCode } from "@/api/schemas";

const KEY = "stacks.pairing";
const LIFETIME_MS = 10 * 60 * 1000;

interface Kept extends PairingCode {
  at: number;
}

function isKept(value: unknown): value is Kept {
  const { server, code, at } = (value ?? {}) as Partial<Kept>;
  return (
    typeof server === "string" &&
    typeof code === "string" &&
    typeof at === "number"
  );
}

/** Keeps what the fragment of `/connect/beam` holds, in place of any before. */
export function keepPairing(fragment: string): void {
  forgetPairing();
  const params = new URLSearchParams(fragment);
  const server = params.get("peer");
  const code = params.get("code");
  if (!server || !code) return;
  const kept: Kept = { server, code, at: Date.now() };
  try {
    window.sessionStorage.setItem(KEY, JSON.stringify(kept));
  } catch {
    // Without storage there is nothing to approve, and the page says so.
  }
}

/** The request waiting for the user's decision, if there is one. */
export function pendingPairing(): PairingCode | null {
  try {
    const kept: unknown = JSON.parse(
      window.sessionStorage.getItem(KEY) ?? "null",
    );
    if (!isKept(kept) || Date.now() - kept.at > LIFETIME_MS) return null;
    return { server: kept.server, code: kept.code };
  } catch {
    return null;
  }
}

export function forgetPairing(): void {
  try {
    window.sessionStorage.removeItem(KEY);
  } catch {
    // Nothing was kept either.
  }
}

/** Where signing in leads: to the request that waits, or else home. */
export function afterSignIn(): "/connect/beam" | "/" {
  return pendingPairing() ? "/connect/beam" : "/";
}
