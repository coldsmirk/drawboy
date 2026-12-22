// What a host needs that draws with a component library of its own, or with none: the provider and
// its hooks, the types of what it is given, the images, the words. `./mantine` is the kit.

export { useFocusComposer } from "./composer-focus";
export type {
  AssistantProviderProps,
  AssistantUiConfig,
  DataPartView,
  DataRenderer,
  FenceProps,
  FenceRenderer,
  InteractionCardProps,
  InteractionRenderer,
  MarkdownMath,
  MarkdownOptions,
  PluggableList,
  ToolFace,
  ToolPartView,
  ToolPhrase,
  ToolRenderer
} from "./context";
export {
  AssistantProvider,
  useAssistant,
  useAssistantLocale,
  useAssistantSelector,
  useAssistantState,
  useAssistantUi,
  useSend
} from "./context";
export type { ImageAttachment } from "./image";
export {
  dataUrlBytes,
  extractImageFiles,
  fileToImageAttachment,
  isFileDrag,
  isSupportedImage,
  SUPPORTED_IMAGE_TYPES
} from "./image";
export type { AssistantLocale } from "./locales";
export { en, locales, zhCN } from "./locales";
export { messageText } from "./message-text";
export { useViewState, ViewStateScope } from "./view-state";
