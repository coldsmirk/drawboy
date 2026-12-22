import { render } from "@testing-library/react";
import { expect, it } from "vitest";

import * as icons from "./icons";

it.each(Object.entries(icons))("%s gives none of its width to the words beside it", (_name, Icon) => {
  const { container } = render(<Icon />);

  expect(container.querySelector("svg")?.style.flexShrink).toBe("0");
});
