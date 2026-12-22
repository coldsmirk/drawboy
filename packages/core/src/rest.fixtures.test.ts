// The golden REST answers (protocol/fixtures/rest, recorded by crates/drawboy-axum/tests/rest_fixtures.rs)
// held against the types a host reads them by: the type check is the test, so a field renamed on
// one side alone fails it.

import type {
  AnswerResponse,
  AssistantStatus,
  CancelResponse,
  CompactResponse,
  ConfigResponse,
  ErrorBody,
  MemoryEntry,
  MemoryPolicy,
  MessageRecord,
  SessionDetail,
  SessionList
} from "./protocol";

import { expect, expectTypeOf, it } from "vitest";

import answer from "../../../protocol/fixtures/rest/answer.json";
import cancel from "../../../protocol/fixtures/rest/cancel.json";
import compaction from "../../../protocol/fixtures/rest/compaction.json";
import config from "../../../protocol/fixtures/rest/config.json";
import error from "../../../protocol/fixtures/rest/error.json";
import memories from "../../../protocol/fixtures/rest/memories.json";
import memory from "../../../protocol/fixtures/rest/memory.json";
import memoryPolicy from "../../../protocol/fixtures/rest/memory_policy.json";
import message from "../../../protocol/fixtures/rest/message.json";
import session from "../../../protocol/fixtures/rest/session.json";
import sessionSince from "../../../protocol/fixtures/rest/session_since.json";
import sessions from "../../../protocol/fixtures/rest/sessions.json";
import status from "../../../protocol/fixtures/rest/status.json";

/**
 * `T` as a JSON import types it: a literal is read as its primitive.
 */
type Read<T> = T extends string
  ? string
  : T extends number
    ? number
    : T extends boolean
      ? boolean
      : { [K in keyof T]: Read<T[K]> };

// Checked as this file is typed.
expectTypeOf(answer).toExtend<Read<AnswerResponse>>();
expectTypeOf(cancel).toExtend<Read<CancelResponse>>();
expectTypeOf(compaction).toExtend<Read<CompactResponse>>();
expectTypeOf(config).toExtend<Read<ConfigResponse>>();
expectTypeOf(error).toExtend<Read<ErrorBody>>();
expectTypeOf(memories).toExtend<{ memories: Array<Read<MemoryEntry>> }>();
expectTypeOf(memory).toExtend<Read<MemoryEntry>>();
expectTypeOf(memoryPolicy).toExtend<Read<MemoryPolicy>>();
expectTypeOf(message).toExtend<Read<MessageRecord>>();
// The messages' own union is held by the recorded turns.
expectTypeOf(session).toExtend<Read<Omit<SessionDetail, "messages">>>();
expectTypeOf(sessionSince).toExtend<Read<Omit<SessionDetail, "messages">>>();
expectTypeOf(sessions).toExtend<Read<SessionList>>();
expectTypeOf(status).toExtend<Read<AssistantStatus>>();

it("names one provider by one id throughout a configuration", () => {
  const {
    kinds,
    providers,
    active,
    offered
  } = config as unknown as ConfigResponse;
  const ids = providers.map(provider => provider.id);

  expect(ids).toContain(active);
  expect(ids).toEqual(expect.arrayContaining(offered.map(model => model.provider)));
  expect(kinds.map(info => info.kind)).toEqual(expect.arrayContaining(providers.map(provider => provider.kind)));
});

it("names the default among the models a user may choose", () => {
  expect(status.models.map(choice => choice.id)).toContain(status.default_model);
});
