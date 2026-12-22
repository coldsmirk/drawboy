import { afterEach, expect, it, vi } from "vitest";

import { PROTOCOL_HEADER } from "./protocol";
import { request, TransportError } from "./transport";

afterEach(() => {
  vi.useRealTimers();
});

const BODY = JSON.stringify({ error: { code: "session_busy", message: "a turn is already running" } });

async function refusedBy(response: Response): Promise<TransportError> {
  const error: unknown = await request(response).catch((error_: unknown) => error_);

  expect(error).toBeInstanceOf(TransportError);

  return error as TransportError;
}

it.each([
  {
    name: "drawboy's, by its code",
    headers: new Headers({ [PROTOCOL_HEADER]: "5" }),
    code: "session_busy",
    message: "a turn is already running"
  },
  {
    name: "a gateway's in the same shape, by none",
    headers: new Headers(),
    code: null,
    message: BODY
  }
])("reads a refusal of $name", async ({
  headers,
  code,
  message
}) => {
  expect(await refusedBy(new Response(BODY, { status: 409, headers }))).toMatchObject({
    status: 409,
    code,
    message,
    retryAfter: null
  });
});

it.each([
  { header: "120", seconds: 120 },
  { header: "Tue, 22 Dec 2026 10:01:30 GMT", seconds: 90 },
  { header: "Tue, 22 Dec 2026 09:00:00 GMT", seconds: 0 },
  { header: "soon", seconds: null }
])("reads how long a refusal asks to be left: $header", async ({ header, seconds }) => {
  vi.useFakeTimers({ now: Date.parse("2026-12-22T10:00:00Z") });

  const { retryAfter } = await refusedBy(new Response("busy", { status: 503, headers: { "retry-after": header } }));

  expect(retryAfter).toBe(seconds);
});
