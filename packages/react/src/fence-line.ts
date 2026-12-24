// A fence's line while a reply is being written. Whose the fence is — a renderer's, a code block's, the
// host's alone — its opening line says, and no sooner than it ends: until then nothing of it is drawn.

/**
 * A line that opens a fence, or closes one, as far as it is written: the marks of the lists and
 * quotes it stands in, then its own, which may still be too few, and on an opening line its language.
 */
export const FENCE_LINE = /^[\t >]*(?:(?:[-*+]|\d{1,9}[).])[\t ]+)*(?<fence>`{1,2}|~{1,2}|`{3,}[^\n\r`]*|~{3}[^\n\r]*)$/;
