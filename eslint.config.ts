// The whole lint stack comes from @coldsmirk/eslint-config (sealed — no rule
// overrides): React + test layers on, "lib" strictness for the published
// @coldsmirk/drawboy-* packages. dist/ is ignored via the built-in gitignore layer.
import { defineEslintConfig } from "@coldsmirk/eslint-config";

export default defineEslintConfig({ react: true, type: "lib" });
