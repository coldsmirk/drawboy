// The HTTP seam shared by the chat and admin clients.

import { PROTOCOL_HEADER } from "./protocol";

/**
 * One request against a mount (`path` is mount-relative): the host's adapter prepends its base
 * URL, carries its authentication, and returns the raw `Response`.
 */
export type Transport = (path: string, init: TransportInit) => Promise<Response>;

export interface TransportInit {
  method: "GET" | "POST" | "PUT" | "DELETE";
  body?: unknown;
  signal?: AbortSignal;
}

/**
 * A request that was refused. `code` is drawboy's, or the code the host behind it refused by
 * (docs/PROTOCOL.md §7.1): `message` is then the refusal's own. It is `null` where something else
 * answered — a gateway, the host's own middleware — whose text `message` keeps.
 */
export class TransportError extends Error {
  readonly status: number;
  readonly code: string | null;
  /**
   * The seconds the refusal asks to be left before another try; `null` where it asks for none.
   */
  readonly retryAfter: number | null;

  constructor(status: number, code: string | null, message: string, retryAfter: number | null = null) {
    super(message);
    this.name = "TransportError";
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

/**
 * Whether drawboy gave the answer, and not something in front of it: each of its answers says the
 * protocol it speaks.
 */
export function isDrawboys(response: Response): boolean {
  return response.headers.has(PROTOCOL_HEADER);
}

// `Retry-After` is a number of seconds, or the date to wait for.
function retryAfterOf(response: Response): number | null {
  const header = response.headers.get("retry-after");

  if (header === null) {
    return null;
  }

  const seconds = /^\d+$/.test(header.trim()) ? Number(header) : (Date.parse(header) - Date.now()) / 1000;

  return Number.isNaN(seconds) ? null : Math.max(0, Math.ceil(seconds));
}

async function refusalOf(response: Response): Promise<TransportError> {
  const { status } = response;
  const retryAfter = retryAfterOf(response);
  const text = await response.text().catch(() => "");

  if (isDrawboys(response)) {
    try {
      const body = JSON.parse(text) as { error?: { code?: unknown; message?: unknown } };
      const { code, message } = body.error ?? {};

      if (typeof code === "string" && typeof message === "string") {
        return new TransportError(status, code, message, retryAfter);
      }
    } catch {
      // Not the protocol's error shape.
    }
  }

  return new TransportError(status, null, text || `the request failed with status ${status}`, retryAfter);
}

/**
 * A response's JSON body, or its refusal as a {@link TransportError}. A `204` resolves to
 * `undefined`.
 */
export async function request<T>(response: Response): Promise<T> {
  if (!response.ok) {
    throw await refusalOf(response);
  }

  if (response.status === 204) {
    return undefined as T;
  }

  return await response.json() as T;
}
