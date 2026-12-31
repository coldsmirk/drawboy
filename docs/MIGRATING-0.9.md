# Moving to 0.9

A tool may answer with images beside its value. The wire is still protocol 5: a tool part gains an
optional `images`, which an older client leaves unread, and the stored transcript keeps its format. Of
the packages, three things ask a host to change, each only where it names what grew:

| where | what to do |
| --- | --- |
| a `ToolResultEntry` built by hand (a test's, an import's) | give it `images: Vec::new()`, or build it from `ToolResultEntry::new` |
| `ToolState::OutputAvailable { output, clipped }` or `Frame::ToolOutputAvailable { .. }` taken apart by every field | read `images` too, or end the pattern with `..` |
| a locale written whole, rather than copied from `en` or `zhCN` | give it `toolImageAlt`, what an image of a tool is called for a reader who does not see it |

New: `ToolOutput::with_image(ToolImage::new(bytes)?)`; `ToolImages`, which draws a call's images for a
`detail` of the host's (the kit draws them where a host gives none, and `ToolJson` does); `confirmImages`
on `Composer`, `AssistantPanel` and `AssistantDrawer`, asked before images come into the draft.
