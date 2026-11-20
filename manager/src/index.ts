import { Hono, type Context } from "hono";
import { DurableObject } from "cloudflare:workers";
import { fromHono, OpenAPIRoute, contentJson } from "chanfana";
import { z } from "zod";

export class HashMapStore extends DurableObject<CloudflareBindings> {
  constructor(ctx: DurableObjectState, env: CloudflareBindings) {
    super(ctx, env);

    ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS items (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
      )
    `);
  }

  set(key: string, value: string): void {
    this.ctx.storage.sql.exec(
      "INSERT OR REPLACE INTO items (key, value) VALUES (?, ?)",
      key,
      value
    );
  }

  get(key: string): string | null {
    const result = this.ctx.storage.sql.exec(
      "SELECT value FROM items WHERE key = ? LIMIT 1",
      key
    ).toArray();
    if (result.length === 0) {
      return null;
    }
    return (result[0] as { value: string }).value;
  }

  remove(key: string): void {
    this.ctx.storage.sql.exec(
      "DELETE FROM items WHERE key = ?",
      key
    );
  }
}

type CloudflareBindings = Cloudflare.Env;
export type AppContext = Context<{ Bindings: CloudflareBindings }>;

// All requests use the same persistent hashmap.
const getStore = (c: AppContext) => {
  const env = c.env || (c.executionCtx as any)?.env;
  const binding = env.HASHMAP_STORE;
  const stub = binding.get(binding.idFromName("global"));
  return stub as unknown as HashMapStore;
};

// Endpoints using Chanfana's OpenAPIRoute pattern
class GetItemEndpoint extends OpenAPIRoute {
  schema = {
    summary: "Get item value",
    request: {
      params: z.object({
        key: z.string().openapi({ description: "The item key" }),
      }),
    },
    responses: {
      200: {
        description: "Returns the item value",
        ...contentJson(z.string()),
      },
      404: {
        description: "Item not found",
        ...contentJson(z.string()),
      },
    },
  };

  async handle(c: AppContext) {
    const data = await this.getValidatedData<typeof this.schema>();
    const key = data.params.key;
    const value = await getStore(c).get(key);
    if (value === null) {
      return c.text("not found", 404);
    }
    return c.text(value);
  }
}

class CreateItemEndpoint extends OpenAPIRoute {
  schema = {
    summary: "Create item with generated UUID v4 key",
    request: {
      body: {
        content: {
          "text/plain": {
            schema: z.string(),
          },
        },
      },
    },
    responses: {
      200: {
        description: "Returns the generated key",
        ...contentJson(z.string()),
      },
    },
  };

  async handle(c: AppContext) {
    const body = await c.req.text();
    const key = crypto.randomUUID();
    await getStore(c).set(key, body);
    return c.text(key);
  }
}

class DeleteItemEndpoint extends OpenAPIRoute {
  schema = {
    summary: "Delete item",
    request: {
      params: z.object({
        key: z.string().openapi({ description: "The item key" }),
      }),
    },
    responses: {
      200: {
        description: "Item deleted successfully",
        ...contentJson(z.string()),
      },
    },
  };

  async handle(c: AppContext) {
    const data = await this.getValidatedData<typeof this.schema>();
    const key = data.params.key;
    await getStore(c).remove(key);
    return c.text("ok");
  }
}

// Create a Hono app
const app = new Hono<{ Bindings: CloudflareBindings }>();

// Initialize Chanfana on the root app, with documentation at /docs
const openapi = fromHono(app, {
  docs_url: "/docs",
  schema: {
    info: {
      title: "ScanManager HashMap API",
      version: "1.0.0",
      description: "API documentation with Chanfana and Hono",
    },
  },
});

openapi.get("/handler/:key", GetItemEndpoint);
openapi.post("/handler", CreateItemEndpoint);
openapi.delete("/handler/:key", DeleteItemEndpoint);

export default app;
