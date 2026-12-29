import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { Miniflare } from "miniflare";

const args = new Set(process.argv.slice(2));
const root = path.resolve(import.meta.dirname, "..");
const buildDir = path.join(root, "build");
const mainJs = path.join(buildDir, "index.js");
const mainWasm = path.join(buildDir, "index_bg.wasm");

if (args.has("--build") || !existsSync(mainJs) || !existsSync(mainWasm)) {
  execFileSync("worker-build", ["--release"], { cwd: root, stdio: "inherit" });
}

const env = {
  DB: { type: "d1", name: "edge-comments", id: "edge-comments" },
  ALLOW_INSECURE_WRITES: {
    type: "text",
    value: process.env.ALLOW_INSECURE_WRITES ?? "true",
  },
};

for (const key of [
  "ALLOWED_ORIGINS",
  "ALLOWED_SITES",
  "TURNSTILE_SECRET",
  "ADMIN_TOKEN",
  "MODERATE_SITES",
  "ADMIN_DISPLAY_NAME",
  "IP_HASH_SALT",
  "NOTIFY_EMAIL_FROM",
  "NOTIFY_EMAIL_TO",
  "NOTIFY_WEBHOOK_URL",
  "NOTIFY_WEBHOOK_SECRET",
]) {
  const val = process.env[key];
  if (val !== undefined && val !== "") {
    env[key] = { type: "text", value: val };
  }
}

// worker-build splits its output over several files; index.js imports the rest.
const modules = Object.fromEntries(
  readdirSync(buildDir, { recursive: true })
    .filter((file) => /\.(js|wasm)$/.test(file) && !file.startsWith("."))
    .map((file) => {
      const contents = readFileSync(path.join(buildDir, file));
      return [
        file.replaceAll(path.sep, "/"),
        file.endsWith(".wasm")
          ? { type: "wasm", contents }
          : { type: "esm", contents: contents.toString("utf8") },
      ];
    }),
);

const mf = new Miniflare({
  host: "127.0.0.1",
  port: Number(process.env.PORT ?? 8787),
  resourcePersistencePath: path.join(root, ".cloudflare", "state", "v3"),
  workers: [
    {
      config: {
        name: "edge-comments",
        compatibilityDate: "2026-07-01",
        manifest: {
          mainModule: "index.js",
          modulesRoot: buildDir,
          modules,
        },
        env,
      },
    },
  ],
});

const db = await mf.getD1Database("DB");
const migrationsDir = path.join(root, "migrations");
if (existsSync(migrationsDir)) {
  // Track applied migrations so restarts don't re-run (or re-log) old files.
  await db
    .prepare(
      "CREATE TABLE IF NOT EXISTS d1_migrations (name TEXT PRIMARY KEY, applied_at INTEGER NOT NULL)",
    )
    .run();
  const files = readdirSync(migrationsDir)
    .filter((f) => f.endsWith(".sql"))
    .sort();
  for (const file of files) {
    const applied = await db
      .prepare("SELECT name FROM d1_migrations WHERE name = ?1")
      .bind(file)
      .first();
    if (applied) {
      continue;
    }
    const raw = readFileSync(path.join(migrationsDir, file), "utf8");
    const statements = raw
      .split(/\r?\n/)
      .filter((line) => !line.trimStart().startsWith("--"))
      .join("\n")
      .split(";")
      .map((s) => s.trim())
      .filter(Boolean);
    if (statements.length > 0) {
      await db.batch(statements.map((stmt) => db.prepare(stmt)));
    }
    await db
      .prepare("INSERT INTO d1_migrations (name, applied_at) VALUES (?1, ?2)")
      .bind(file, Date.now())
      .run();
    console.log(`applied migration ${file}`);
  }
}

const url = await mf.ready;
console.log(`edge-comments local dev server listening at ${url.origin}`);

for (const signal of ["SIGINT", "SIGTERM"]) {
  process.on(signal, async () => {
    await mf.dispose();
    process.exit(0);
  });
}
