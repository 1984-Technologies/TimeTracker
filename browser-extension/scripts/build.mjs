import { build } from "esbuild";
import { cp, mkdir, rm } from "node:fs/promises";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
for (const browser of ["chromium", "firefox"]) {
  const outdir = `${root}dist/${browser}`;
  await rm(outdir, { recursive: true, force: true });
  await mkdir(outdir, { recursive: true });
  await build({
    entryPoints: [`${root}src/background.ts`, `${root}src/options.ts`],
    outdir, bundle: true, format: "iife", target: ["chrome120", "firefox128"],
    define: { BROWSER_FAMILY: JSON.stringify(browser) },
    legalComments: "none",
  });
  await cp(`${root}public`, outdir, { recursive: true });
  await cp(`${root}manifests/${browser}.json`, `${outdir}/manifest.json`);
}
