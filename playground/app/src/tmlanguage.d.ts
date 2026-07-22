// The vendored textmate grammar, typed at the boundary as what shiki consumes. Letting
// `resolveJsonModule` infer the literal type instead would fight RawGrammar's field types
// (tmLanguage JSON uses 0/1 where the interface says boolean) — shiki validates the actual
// structure at load time.
declare module "*.tmLanguage.json" {
  import type { LanguageRegistration } from "shiki";

  const grammar: Omit<LanguageRegistration, "name">;

  export default grammar;
}
