// The client's latest notice as a dismissible banner — a refused send, a failed load, an answer
// that did not go through — with what the server said beneath when it said more (in the
// locale's words for the refusals it names by a fixed code). The formed
// panel renders it unless the host surfaces notices itself (the client's `notify`).

import { TransportError } from "@coldsmirk/drawboy-core";
import { Alert, Text } from "@mantine/core";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "./context";
import { IconAlert } from "./icons";

export function NoticeBanner() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const notice = useAssistantSelector(state => state.notice);

  if (notice === null) {
    return null;
  }

  const text = (locale.clientNotices as Partial<Record<string, string>>)[notice.code] ?? notice.code;
  // What the server said, in the locale's words where the code has fixed ones.
  const said = notice.error instanceof TransportError
    ? locale.serverErrors[notice.error.code] ?? notice.error.message
    : null;
  const detail = said === text ? null : said;

  return (
    <Alert
      withCloseButton
      className="drawboy-notice"
      closeButtonLabel={locale.dismiss}
      color={notice.code === "compact_noop" ? "gray" : "yellow"}
      data-code={notice.code}
      icon={<IconAlert size={16} />}
      p="xs"
      role="status"
      variant="light"
      onClose={() => client.dismissNotice()}
    >
      <Text size="sm">{text}</Text>

      {detail === null
        ? null
        : (
            <Text c="dimmed" size="xs">
              {detail}
            </Text>
          )}
    </Alert>
  );
}
