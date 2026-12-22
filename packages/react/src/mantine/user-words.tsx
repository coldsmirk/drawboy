// What the user said, at the transcript's far side.

import type { ReactNode } from "react";

import { Text } from "@mantine/core";

export function UserWords({ text, children }: { text: string[]; children?: ReactNode }) {
  return (
    <div className="drawboy-user-row">
      <div className="drawboy-user-bubble">
        {children}

        {text.map((words, index) => (
          <Text key={index} className="drawboy-user-text" size="sm">
            {words}
          </Text>
        ))}
      </div>
    </div>
  );
}
