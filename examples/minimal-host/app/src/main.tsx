import { MantineProvider } from "@mantine/core";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./app";

import "@mantine/core/styles.css";
import "@mantine/code-highlight/styles.css";
import "@coldsmirk/drawboy-react/mantine/styles.css";
import "./app.css";

const root = document.querySelector("#root");

if (root) {
  createRoot(root).render(
    <StrictMode>
      <MantineProvider>
        <App />
      </MantineProvider>
    </StrictMode>
  );
}
