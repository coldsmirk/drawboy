// What a host needs that draws with a component library of its own, or with none: the provider and
// its hooks, what a host says of its tools and how it is resolved, how a message stands in the
// transcript, the card that waits, and the words. `./mantine` is the kit.

export type { AnsweredQuestion } from "./answers";
export { answeredQuestions, denialReason } from "./answers";
export { useFocusComposer } from "./composer-focus";
export type {
  AssistantProviderProps,
  AssistantUiConfig,
  DataRenderer,
  FenceProps,
  FenceRenderer,
  FenceRenderers,
  MarkdownMath,
  MarkdownOptions,
  PluggableList
} from "./context";
export {
  AssistantProvider,
  useAssistant,
  useAssistantLocale,
  useAssistantSelector,
  useAssistantState,
  useAssistantUi,
  useSend,
  useSubmitDraft,
  useTurnOptions
} from "./context";
export type {
  Said,
  ToolCallProps,
  ToolCardProps,
  ToolDisplay,
  ToolFace,
  ToolFaces,
  WaitingCard
} from "./faces";
export { displayOf, faceMember } from "./faces";
export {
  extractImageFiles,
  fileToImageAttachment,
  isFileDrag,
  isSupportedImage,
  SUPPORTED_IMAGE_TYPES
} from "./image";
export type { AssistantLocale } from "./locales";
export { en, locales, zhCN } from "./locales";
export { messageText } from "./message-text";
export type { ToolPhraseProps } from "./tool-words";
export { ToolIcon, ToolOutcome, ToolPhrase, ToolSaid, ToolSubject, useToolLabel } from "./tool-words";
export type { ActivityStep, ReasoningPart, TranscriptBlock, TranscriptFaces } from "./transcript-blocks";
export { transcriptBlocks, underWay, worksUnseen } from "./transcript-blocks";
export { useViewState, ViewStateRoot, ViewStateScope } from "./view-state";
export { useWaitingCard } from "./waiting-card";
export { errorWords, obstacleWords, turnEndWords } from "./words";
