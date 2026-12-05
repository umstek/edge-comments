import * as Alchemy from "alchemy";
import * as Cloudflare from "@alchemy.run/cloudflare";
import * as Effect from "effect/Effect";

const ACCOUNT_ID = "84852d6800f7db35978215369b76b2b7";

export default Alchemy.Stack(
  "edge-comments",
  {
    providers: Cloudflare.providers(),
    state: Cloudflare.state({ accountId: ACCOUNT_ID }),
  },
  Effect.gen(function* () {
    const stage = yield* Alchemy.Stage;
    if (stage !== "staging" && stage !== "production") {
      throw new Error(`Unsupported stage "${stage}" (expected "staging" or "production").`);
    }

    const isProd = stage === "production";
    const db = yield* Cloudflare.D1.Database("CommentsDb", {
      name: isProd ? "edge-comments" : "edge-comments-staging",
      migrations: "./migrations",
    });

    const optionalEnv: Record<string, string> = {};
    const allowedOrigins = process.env.ALLOWED_ORIGINS?.trim();
    if (allowedOrigins) {
      optionalEnv.ALLOWED_ORIGINS = allowedOrigins;
    }
    const allowedSites = process.env.ALLOWED_SITES?.trim();
    if (allowedSites) {
      optionalEnv.ALLOWED_SITES = allowedSites;
    }

    const worker = yield* Cloudflare.Worker("EdgeComments", {
      name: isProd ? "edge-comments" : "edge-comments-staging",
      main: "./build/index.js",
      bundle: false,
      domain: isProd ? "comments.umstek.com" : "comments.staging.umstek.com",
      workersDev: true,
      compatibility: {
        date: "2026-07-01",
      },
      observability: {
        enabled: true,
      },
      env: {
        DB: db,
        ...optionalEnv,
      },
    });

    return {
      url: worker.url,
      databaseId: db.databaseId,
      databaseName: db.databaseName,
    };
  }),
);
