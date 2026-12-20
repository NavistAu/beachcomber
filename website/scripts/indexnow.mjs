#!/usr/bin/env node
// Post-deploy IndexNow ping: reads build/indexnow.txt and build/sitemap*.xml,
// then notifies https://api.indexnow.org/indexnow for production hosts.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";

const distDir = path.resolve(process.argv[2] ?? "build");
const keyPath = path.join(distDir, "indexnow.txt");
if (!existsSync(keyPath)) {
  console.warn(`indexnow: skipped (${keyPath} not found)`);
  process.exit(0);
}

const key = readFileSync(keyPath, "utf8").trim();
if (!/^[a-zA-Z0-9-]{8,128}$/.test(key)) {
  console.warn("indexnow: skipped (invalid key format in indexnow.txt)");
  process.exit(0);
}

const urls = new Set();
for (const entry of readdirSync(distDir)) {
  if (!/^sitemap.*\.xml$/i.test(entry)) continue;
  const xml = readFileSync(path.join(distDir, entry), "utf8");
  for (const match of xml.matchAll(/<url>[\s\S]*?<loc>\s*([^<\s]+)\s*<\/loc>[\s\S]*?<\/url>/gi)) {
    urls.add(match[1]);
  }
}

const urlList = [...urls];
if (urlList.length === 0) {
  console.warn(`indexnow: skipped (no <url><loc> entries in ${distDir}/sitemap*.xml)`);
  process.exit(0);
}

const first = new URL(urlList[0]);
const host = first.hostname;
if (
  first.protocol !== "https:" ||
  host === "localhost" ||
  host.endsWith(".pages.dev") ||
  host.startsWith("staging.") ||
  host.startsWith("preview.")
) {
  console.log(`indexnow: skipped non-production host (${host})`);
  process.exit(0);
}

const payload = {
  host,
  key,
  keyLocation: `${first.origin}/indexnow.txt`,
  urlList,
};

try {
  const res = await fetch("https://api.indexnow.org/indexnow", {
    method: "POST",
    headers: { "Content-Type": "application/json; charset=utf-8" },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(10_000),
  });
  if (res.ok) {
    console.log(`indexnow: submitted ${urlList.length} URL(s) for ${host} (HTTP ${res.status})`);
  } else {
    const body = await res.text().catch(() => "");
    console.warn(`indexnow: ${host} returned HTTP ${res.status}${body ? `: ${body.slice(0, 200)}` : ""}`);
  }
} catch (err) {
  console.warn(`indexnow: request failed for ${host}: ${err instanceof Error ? err.message : String(err)}`);
}
