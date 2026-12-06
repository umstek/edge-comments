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
    const moderateSites = process.env.MODERATE_SITES?.trim();
    if (moderateSites) {
      optionalEnv.MODERATE_SITES = moderateSites;
    }
    const adminDisplayName = process.env.ADMIN_DISPLAY_NAME?.trim();
    if (adminDisplayName) {
      optionalEnv.ADMIN_DISPLAY_NAME = adminDisplayName;
    }
    const notifyEmailFrom = process.env.NOTIFY_EMAIL_FROM?.trim();
    if (notifyEmailFrom) {
      optionalEnv.NOTIFY_EMAIL_FROM = notifyEmailFrom;
    }
    const notifyEmailTo = process.env.NOTIFY_EMAIL_TO?.trim();
    if (notifyEmailTo) {
      optionalEnv.NOTIFY_EMAIL_TO = notifyEmailTo;
    }
    const notifyWebhookUrl = process.env.NOTIFY_WEBHOOK_URL?.trim();
    if (notifyWebhookUrl) {
      optionalEnv.NOTIFY_WEBHOOK_URL = notifyWebhookUrl;
    }

    // Optional send_email binding for new-comment notifications. Only
    // attached when NOTIFY_EMAIL_TO is set (requires a verified destination
    // address on the account).
    const emailBinding = notifyEmailTo
      ? yield* Cloudflare.Email.SendEmail("NotifyEmail", {
          destinationAddress: notifyEmailTo,
        })
      : undefined;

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
        ...(emailBinding ? { EMAIL: emailBinding } : {}),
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
