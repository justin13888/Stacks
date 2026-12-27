// Vitest global setup: serve the kynos contract harness on an ephemeral port
// for the round-trip suite, and stop it afterwards.
//
// Cargo builds the example and names the binary, rather than this file fixing
// its path, so CARGO_TARGET_DIR and a stale build are both handled. The build
// is a step of its own because it may wait a long time for another cargo
// process to release the target directory: only the built binary's startup is
// timed.

import { type ChildProcess, spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import type { TestProject } from "vitest/node";

declare module "vitest" {
  export interface ProvidedContext {
    baseUrl: string;
  }
}

const manifest = fileURLToPath(
  new URL("../../../api/Cargo.toml", import.meta.url),
);

/** How long the built harness may take to report its address. */
const STARTUP_TIMEOUT_MS = 60_000;

/** The members read from cargo's JSON messages, one message per line. */
interface CargoMessage {
  reason: string;
  target?: { name: string; kind: string[] };
  executable?: string | null;
}

/** Build the harness, however long cargo takes, and return its binary's path. */
function build(): Promise<string> {
  const cargo = spawn(
    "cargo",
    [
      "build",
      "--quiet",
      "--message-format=json-render-diagnostics",
      "--manifest-path",
      manifest,
      "--example",
      "contract",
    ],
    { stdio: ["ignore", "pipe", "inherit"] },
  );
  return new Promise((resolve, reject) => {
    let output = "";
    cargo.stdout.setEncoding("utf8");
    cargo.stdout.on("data", (chunk: string) => {
      output += chunk;
    });
    cargo.on("error", reject);
    cargo.on("close", (code, signal) => {
      if (code !== 0) {
        reject(new Error(`harness did not build (${code ?? signal})`));
        return;
      }
      for (const line of output.split("\n")) {
        if (!line.startsWith("{")) continue;
        const { reason, target, executable } = JSON.parse(line) as CargoMessage;
        if (
          reason === "compiler-artifact" &&
          target?.name === "contract" &&
          target.kind.includes("example") &&
          executable
        ) {
          resolve(executable);
          return;
        }
      }
      reject(new Error("cargo did not name the harness binary"));
    });
  });
}

function start(
  binary: string,
): Promise<{ child: ChildProcess; baseUrl: string }> {
  const child = spawn(binary, ["serve"], {
    stdio: ["ignore", "pipe", "inherit"],
  });
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      child.kill();
      reject(
        new Error(`harness did not start within ${STARTUP_TIMEOUT_MS} ms`),
      );
    }, STARTUP_TIMEOUT_MS);
    let output = "";
    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => {
      output += chunk;
      const match = /listening on (http:\/\/\S+)/.exec(output);
      if (match?.[1] !== undefined) {
        clearTimeout(timer);
        resolve({ child, baseUrl: match[1] });
      }
    });
    child.on("exit", (code, signal) => {
      clearTimeout(timer);
      reject(new Error(`harness exited before listening (${code ?? signal})`));
    });
    child.on("error", (error) => {
      clearTimeout(timer);
      reject(error);
    });
  });
}

export default async function setup(project: TestProject) {
  const { child, baseUrl } = await start(await build());
  project.provide("baseUrl", baseUrl);
  return () => {
    child.kill();
  };
}
