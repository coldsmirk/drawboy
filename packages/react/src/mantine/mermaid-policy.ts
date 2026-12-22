// What a mermaid diagram may do by itself. mermaid fetches while it renders — an image shape's
// picture, a sequence actor's icon, an `<img>` in a label, a `url()` in a style — so sanitizing
// the finished SVG is too late: a source is judged before it renders, from its text alone, and
// one that could make the browser fetch anything renders only when the reader asks (the Markdown
// image policy: nothing model-written loads by itself). The judgment is conservative — a false
// positive costs a click, a miss a zero-click request — and reads the source both as written and
// as the layers between it and the page decode it (mermaid's entity codes and HTML's character
// references, JSON/YAML/JavaScript and CSS escapes, CSS comments), so an encoded construct counts
// like a plain one. Plain links (`click … href`) load nothing by themselves and do not count.
// Whatever renders, renders under the configuration lockdown below.

/**
 * mermaid's `secure` list — configuration a diagram's directives and front matter may not
 * change: mermaid's defaults, and every key that carries CSS or label markup (the stylesheet,
 * theme variables, fonts, the label-HTML switch, the sanitizer's configuration).
 */
export const SECURE_KEYS = [
  "secure",
  "securityLevel",
  "startOnLoad",
  "maxTextSize",
  "suppressErrorRendering",
  "maxEdges",
  "themeCSS",
  "themeVariables",
  "fontFamily",
  "altFontFamily",
  "dompurifyConfig",
  "htmlLabels"
];

/**
 * What makes the browser fetch: a CSS function that takes a URL (vendor-prefixed forms included)
 * or an at-rule that loads, anywhere — style statements, `classDef`, directives, front matter; a
 * node's `img` (an image shape, whose picture loads as the diagram renders — matched anywhere, as
 * YAML aliases can spell the key); and a sequence actor's `properties` (their `icon` is an image,
 * and an escaped JSON key hides it, so any counts) or `details` (properties read from the page).
 */
const FETCHING = [
  /\b(?:url|image-set|image|cross-fade|element|src)\s*\(/i,
  /@\s*(?:import|font-face)\b/i,
  /\bimg\b/i,
  /(?:^|;)[^\S\n]*(?:properties|details)\b[^\n:;]*:/im
];

/**
 * Label markup that loads nothing: text formatting, without attributes.
 */
const TEXT_TAGS = new Set(["b", "br", "code", "div", "em", "i", "p", "s", "small", "span", "strong", "sub", "sup", "u"]);

/**
 * A tag: its name — which ends at whitespace, `/`, or `>` (`a<b"` is text) — then what stands
 * before its `>`.
 */
const TAG = /<\/?(?<name>[a-z][\da-z-]*)(?=[\s/>]|$)(?<attributes>[^>]*)/gi;

/**
 * Whether `text` holds a tag that could load something: one outside TEXT_TAGS, or one with
 * attributes. mermaid's annotations (`<<interface>>`, `<<choice>>`) are its syntax, not tags.
 */
function hasMarkup(text: string): boolean {
  for (const match of text.matchAll(TAG)) {
    const { name = "", attributes = "" } = match.groups ?? {};
    const bare = /^\s*(?:\/\s*)?$/.test(attributes);
    const annotation = bare && text[match.index - 1] === "<" && text.startsWith(">>", match.index + match[0].length);

    if (!annotation && !(bare && TEXT_TAGS.has(name.toLowerCase()))) {
      return true;
    }
  }

  return false;
}

/**
 * The named character references that spell a character the rules read — among the named
 * references that decode to ASCII at all, the only letters are `fjlig`'s. `&lt;` is left alone:
 * a reference decodes inside text or an attribute value, never into markup, and labels spell
 * generics with it (`List&lt;T&gt;`).
 */
const NAMED: Partial<Record<string, string>> = {
  ast: "*",
  bsol: "\\",
  colon: ":",
  commat: "@",
  fjlig: "fj",
  lpar: "(",
  midast: "*",
  newline: "\n",
  semi: ";",
  sol: "/",
  tab: "\t"
};

/**
 * A hexadecimal character reference (`&#x28;` — the semicolon optional, as browsers read them).
 */
const HEX_REFERENCE = /&#x(?<hex>[\da-f]+);?/gi;

/**
 * A decimal character reference: HTML's (`&#40;`) or mermaid's entity code (`#40;`), which the
 * finished SVG carries as HTML's.
 */
const DECIMAL_REFERENCE = /(?:&|(?=#\d+;))#(?<decimal>\d+);?/g;

/**
 * A named character reference: HTML's (`&lpar;`) or mermaid's entity code (`#lpar;`).
 */
const NAMED_REFERENCE = /(?:&|#(?=[a-z]+;))(?<name>[a-z]+);?/gi;

/**
 * A JSON / YAML / JavaScript escape by code point: `\x3c`, `\u003c`, `\u{3c}`, `\U0000003c`.
 */
const SCRIPT_ESCAPE = /\\(?:x[\dA-Fa-f]{2}|u[\dA-Fa-f]{4}|u\{[\dA-Fa-f]{1,6}\}|U[\dA-Fa-f]{8})/g;

/**
 * A CSS escape by code point: up to six hex digits, then one optional whitespace.
 */
const CSS_ESCAPE = /\\(?<hex>[\da-f]{1,6})(?:\r\n|[\t\n\f\r ])?/gi;

/**
 * Decoding passes: more layers than anything between a source and the page applies — bounded,
 * as each pass costs a scan of the source.
 */
const DEPTH = 4;

/**
 * The character at a code point — past the last one, the replacement character.
 */
function character(code: number): string {
  return code <= 0x10_FF_FF ? String.fromCodePoint(code) : "\u{FFFD}";
}

function fromHex(hex: string): string {
  return character(Number.parseInt(hex, 16));
}

/**
 * One pass of every decoding at once. A CSS escape never starts with `x`, `u`, or `U`, so the
 * script and CSS escapes cannot misread each other; an escape of any other character is the
 * character (CSS, JSON, and mermaid's own string grammars all read it so).
 */
function decode(text: string): string {
  return text
    // stylis drops comments from mermaid's stylesheet, joining what they split.
    .replaceAll(/\/\*[\s\S]*?(?:\*\/|$)/g, "")
    .replaceAll(HEX_REFERENCE, (_reference, hex: string) => fromHex(hex))
    .replaceAll(DECIMAL_REFERENCE, (_reference, decimal: string) => character(Number(decimal)))
    .replaceAll(NAMED_REFERENCE, (reference, name: string) => NAMED[name.toLowerCase()] ?? reference)
    // The digits follow the two-character prefix, braced or not.
    .replaceAll(SCRIPT_ESCAPE, escape => fromHex(escape.slice(2).replaceAll(/[{}]/g, "")))
    .replaceAll(CSS_ESCAPE, (_escape, hex: string) => fromHex(hex))
    // An escaped line break joins the lines (a YAML one drops the next line's indentation).
    .replaceAll(/\\(?:\r\n|[\n\f\r\u{2028}\u{2029}])[\t ]*/gu, "")
    .replaceAll(/\\(?<escaped>[\s\S])/g, "$<escaped>");
}

/**
 * Whether rendering `source` could make the browser fetch something: it reads as markup other
 * than attribute-free text formatting, or it holds a construct in FETCHING — as written, or
 * once decoded.
 */
export function loadsExternalContent(source: string): boolean {
  let decoded = source;

  for (let pass = 0; pass < DEPTH; pass++) {
    const next = decode(decoded);

    if (next === decoded) {
      break;
    }

    decoded = next;
  }

  return [source, decoded].some(text => hasMarkup(text) || FETCHING.some(pattern => pattern.test(text)));
}
