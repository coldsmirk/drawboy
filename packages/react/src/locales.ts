// The UI's fixed strings, per locale: English by default, and a zh-CN pack beside it. A host gives
// one to <AssistantProvider locale={...}>, or a copy with words of its own: it is plain data.
//
// What the protocol sends as a code is said here; a host's own refusal, and a compaction's memo,
// come in the words the server gave them.

import type {
  AssistantErrorCode,
  CompactionMode,
  FailureClass,
  Interaction,
  NoticeCode,
  RefusalCode,
  ToolState,
  TurnErrorCode
} from "@coldsmirk/drawboy-core";

/**
 * Every fixed string the components render.
 */
export interface AssistantLocale {
  assistantTitle: string;
  newSession: string;
  sessions: string;
  sessionsEmpty: string;
  sessionsFailed: string;
  sessionsRetry: string;
  sessionsMore: string;
  sessionRunning: string;
  /**
   * A conversation whose first message gave it no title (an image alone).
   */
  sessionUntitled: string;
  deleteSession: string;
  confirmDelete: string;
  emptyTitle: string;
  /**
   * A stored conversation is loading into the empty view (the loader's accessible name).
   */
  loadingSession: string;
  composerPlaceholder: string;
  /**
   * The composer's placeholder while an approval waits: words sent answer it.
   */
  composerPlaceholderApproval: string;
  /**
   * The composer's placeholder while the assistant is off (it takes no input then).
   */
  composerPlaceholderOff: string;
  send: string;
  /**
   * The send button while a reply runs: the message waits for it.
   */
  queueSend: string;
  /**
   * The send button while an approval waits: the words decline it, and say what to do instead.
   */
  sendAnswer: string;
  stop: string;
  stopping: string;
  queuedLabel: string;
  removeQueued: string;
  attachImage: string;
  removeImage: string;
  composerHints: {
    imagesUnsupported: string;
    /**
     * `max` is 0 where the assistant takes no images at all.
     */
    tooManyImages: (max: number) => string;
    imageTooLarge: (maxMegabytes: string) => string;
    imageUnreadable: string;
    messageTooLong: (length: number, max: number) => string;
  };
  attachmentAlt: (ordinal: number) => string;
  thinking: string;
  reasoningLabel: string;
  /**
   * The provider hiccup a running reply waits out.
   */
  retrying: (attempt: number, maxAttempts: number, reason: string) => string;
  /**
   * A provider failure, by class: the cause a retry names, and a failed turn's error.
   */
  failureClasses: Record<FailureClass, string>;
  /**
   * A turn whose end could not be saved: yet, or at all.
   */
  unsavedTurns: Record<Exclude<TurnErrorCode, FailureClass>, string>;
  /**
   * The conversation's reply runs without this view's stream (opened mid-reply, or the
   * connection broke while it ran on).
   */
  observing: string;
  /**
   * How a call stands, on its line: what came of an act the user approved or declined, and of a
   * call that did not succeed.
   */
  toolStates: Record<ToolState, string>;
  /**
   * A question the user answered, on its line.
   */
  questionAnswered: string;
  /**
   * Beneath the line of a call whose end was never observed: what to do about it.
   */
  unknownOutcome: string;
  /**
   * What a call is doing, where the host has no words for it: its label, under way.
   */
  callUnderWay: (label: string) => string;
  /**
   * Between what one call did and what the next did, in a line that says several.
   */
  callSeparator: string;
  /**
   * How a call that did not succeed ended, after its words in a line that says several: set apart,
   * so that it is read of that call alone.
   */
  callEnding: (state: string) => string;
  /**
   * Between what a call did and what came of it.
   */
  resultSeparator: string;
  toolInput: string;
  toolOutput: string;
  /**
   * What an image a tool gave is called, for a reader who does not see it.
   */
  toolImageAlt: (ordinal: number) => string;
  toolError: string;
  /**
   * Beneath a value that was cut to fit.
   */
  toolClipped: string;
  /**
   * A card that waits on the user: on the card, on the way back to it when it is out of view, and
   * announced as it appears.
   */
  interactionWaiting: Record<Interaction["kind"], string>;
  /**
   * The approval card's button where the host has no label for the act (one it has names the
   * button).
   */
  approve: string;
  deny: string;
  questionTitle: string;
  questionMultiSelectBadge: string;
  questionOtherOption: string;
  questionOtherPlaceholder: string;
  submitAnswers: string;
  answerTooLong: (bytes: number, max: number) => string;
  /**
   * Words that would decline an approval, past what an answer carries.
   */
  denialTooLong: (bytes: number, max: number) => string;
  compactionSeams: Record<CompactionMode, string>;
  showSummary: string;
  hideSummary: string;
  /**
   * The gauge's name. It begins with the figure the gauge draws, `${percent}%`, outside any
   * parenthetical, which a check of a name against its visible label leaves out (WCAG 2.5.3).
   */
  contextGauge: (used: string, max: string, percent: number, estimated: boolean) => string;
  contextGaugeCompactHint: string;
  compactNow: string;
  compactExplanation: string;
  compacting: string;
  /**
   * There was nothing to compact.
   */
  compactUnchanged: string;
  /**
   * The model picker's name, naming the model the next message goes to.
   */
  modelPickerLabel: (model: string) => string;
  /**
   * Marks the deployment's default in the picker.
   */
  modelPickerDefault: string;
  /**
   * The picker entry opening an operator's default-model switcher.
   */
  modelSwitcherOpen: string;
  modelSwitcherTitle: string;
  modelSwitcherEmpty: string;
  /**
   * The operator's providers are being read (the loader's accessible name).
   */
  modelSwitcherReading: string;
  modelSwitcherUnreadable: string;
  /**
   * The default is as it was: the server refused the switch.
   */
  modelSwitcherRefused: string;
  modelSwitcherActive: string;
  modelSwitcherNeedsKey: string;
  modelSwitcherNeedsEndpoint: string;
  modelSwitcherNeedsModel: string;
  copyMessage: string;
  copiedMessage: string;
  /**
   * Asks the question of a failed turn again.
   */
  askAgain: string;
  /**
   * A turn the provider failed, by its cause (a {@link AssistantLocale.failureClasses} entry).
   */
  turnFailed: (cause: string) => string;
  codeCopy: string;
  codeCopied: string;
  codeExpand: string;
  codeCollapse: string;
  mermaidRendering: string;
  mermaidFailed: string;
  mermaidEnlarge: string;
  mermaidPreviewTitle: string;
  mermaidZoomIn: string;
  mermaidZoomOut: string;
  mermaidZoomFit: string;
  mermaidClosePreview: string;
  mermaidViewSource: string;
  mermaidViewDiagram: string;
  /**
   * A diagram that would load external content as it renders waits for the reader's request.
   */
  mermaidExternal: string;
  mermaidRender: string;
  htmlPreview: string;
  htmlViewSource: string;
  htmlPreviewTitle: string;
  /**
   * A preview that navigated away was closed.
   */
  htmlNavigated: string;
  /**
   * An image the markdown policy kept from loading, as the link that opens it.
   */
  imageBlocked: (host: string) => string;
  jumpToLatest: string;
  sourcesLabel: string;
  partFailed: string;
  dismiss: string;
  /**
   * Why a turn stopped short (notice parts).
   */
  notices: Record<NoticeCode, string>;
  /**
   * A notice code this version does not know (a newer server's).
   */
  unknownNotice: (code: string) => string;
  /**
   * What a request of the client's met (the error banner).
   */
  errors: Record<AssistantErrorCode, string>;
  /**
   * Drawboy's own refusals by their code, beneath the error, in place of the server's message
   * (English, and for whoever diagnoses). A host's own refusal shows the message it came with.
   */
  serverErrors: Record<RefusalCode, string>;
  /**
   * Drawboy's own tools (ask_question, load_tool_group, remember, forget_memory) where the
   * host's `tools` registry has no label for the name: the act, what a call is doing, and what it
   * did.
   */
  builtinTools: Record<string, { label: string; doing: string; done: string }>;
}

export const en: AssistantLocale = {
  assistantTitle: "AI assistant",
  newSession: "New conversation",
  sessions: "Conversations",
  sessionsEmpty: "No conversations yet",
  sessionsFailed: "The conversations could not be loaded.",
  sessionsRetry: "Try again",
  sessionsMore: "Show more",
  sessionRunning: "A reply is in progress",
  sessionUntitled: "Untitled conversation",
  deleteSession: "Delete conversation",
  confirmDelete: "Click again to delete",
  emptyTitle: "How can I help?",
  loadingSession: "Loading the conversation…",
  composerPlaceholder: "Write a message",
  composerPlaceholderApproval: "To change it, say what you want instead",
  composerPlaceholderOff: "The assistant is off.",
  send: "Send",
  queueSend: "Send when this reply ends",
  sendAnswer: "Decline, and say this instead",
  stop: "Stop generating",
  stopping: "Stopping…",
  queuedLabel: "Queued",
  removeQueued: "Remove queued message",
  attachImage: "Attach image",
  removeImage: "Remove image",
  composerHints: {
    imagesUnsupported: "The current model does not accept images.",
    tooManyImages: max => max === 0 ? "Images are not accepted here." : `At most ${max} images per message.`,
    imageTooLarge: maxMegabytes => `An image is larger than ${maxMegabytes} MB even after downscaling.`,
    imageUnreadable: "An image could not be read.",
    messageTooLong: (length, max) => `The message is ${length} characters long; the limit is ${max}.`
  },
  attachmentAlt: ordinal => `Attachment ${ordinal}`,
  thinking: "Thinking…",
  reasoningLabel: "Reasoning",
  retrying: (attempt, maxAttempts, reason) => `${reason} — retrying (${attempt}/${maxAttempts})…`,
  failureClasses: {
    context_overflow: "The conversation is too long for the model",
    rate_limited: "The provider is rate limiting",
    overloaded: "The provider is overloaded",
    server_error: "The provider had an error",
    timeout: "The provider timed out",
    network: "The provider could not be reached",
    authentication: "The provider refused the API key",
    permission_denied: "The provider denied access",
    quota_exceeded: "The provider quota is used up",
    invalid_request: "The provider rejected the request",
    content_filtered: "The provider's content filter intervened",
    empty_response: "The model returned nothing",
    truncated: "The reply was cut off",
    other: "The provider request failed"
  },
  unsavedTurns: {
    commit_pending: "This reply is not saved yet; the server is still trying.",
    commit_failed: "This reply could not be saved and may be missing when the conversation is opened again."
  },
  observing: "A reply is in progress in this conversation; it appears here when it ends.",
  toolStates: {
    input_streaming: "Preparing",
    input_available: "Running",
    approval_requested: "Waiting for you",
    approval_responded: "Running",
    output_available: "Done",
    output_error: "Failed",
    output_denied: "Not done",
    output_unknown: "Outcome unknown",
    not_executed: "Not run"
  },
  questionAnswered: "Answered",
  unknownOutcome: "It may have taken effect. Check before trying again.",
  callUnderWay: label => `${label}…`,
  callSeparator: ", ",
  callEnding: state => ` (${state.toLowerCase()})`,
  resultSeparator: " · ",
  toolInput: "Input",
  toolOutput: "Result",
  toolImageAlt: ordinal => `Image ${ordinal} of the result`,
  toolError: "Error",
  toolClipped: "Cut to fit; the whole of it is longer.",
  interactionWaiting: {
    question: "Waiting for your answer",
    approval: "Waiting for your confirmation"
  },
  approve: "Approve",
  deny: "Deny",
  questionTitle: "The assistant needs a few answers",
  questionMultiSelectBadge: "Multiple choice",
  questionOtherOption: "Other (type your own)",
  questionOtherPlaceholder: "Type your answer…",
  submitAnswers: "Submit answers",
  answerTooLong: (bytes, max) => `The answers are too long (${bytes} of ${max} bytes).`,
  denialTooLong: (bytes, max) => `Too long to answer the confirmation with (${bytes} of ${max} bytes).`,
  compactionSeams: {
    summary: "Earlier conversation compacted into a summary",
    truncate: "Earlier conversation truncated to fit the context"
  },
  showSummary: "Show summary",
  hideSummary: "Hide summary",
  contextGauge: (used, max, percent, estimated) => `${percent}% of context used (${used} / ${max}${estimated ? ", estimated" : ""})`,
  contextGaugeCompactHint: " · click to compact",
  compactNow: "Compact now",
  compactExplanation:
    "Compress the earlier conversation into a summary to free context space. Key conclusions are kept.",
  compacting: "Compacting context…",
  compactUnchanged: "Nothing to compact yet.",
  modelPickerLabel: model => `Choose a model (now ${model})`,
  modelPickerDefault: "Default",
  modelSwitcherOpen: "Change the default model…",
  modelSwitcherTitle: "Default model",
  modelSwitcherEmpty: "No providers configured yet.",
  modelSwitcherReading: "Reading the providers…",
  modelSwitcherUnreadable: "The providers could not be read.",
  modelSwitcherRefused: "The default model could not be changed.",
  modelSwitcherActive: "Active",
  modelSwitcherNeedsKey: "Needs API key",
  modelSwitcherNeedsEndpoint: "Needs endpoint",
  modelSwitcherNeedsModel: "Needs model",
  copyMessage: "Copy",
  copiedMessage: "Copied",
  askAgain: "Ask again",
  turnFailed: cause => `${cause}, so the reply stopped.`,
  codeCopy: "Copy code",
  codeCopied: "Copied",
  codeExpand: "Show full code",
  codeCollapse: "Collapse code",
  mermaidRendering: "Rendering diagram…",
  mermaidFailed: "The diagram could not be rendered; showing its source.",
  mermaidEnlarge: "Enlarge diagram",
  mermaidPreviewTitle: "Diagram preview",
  mermaidZoomIn: "Zoom in",
  mermaidZoomOut: "Zoom out",
  mermaidZoomFit: "Fit to view",
  mermaidClosePreview: "Close preview",
  mermaidViewSource: "View source",
  mermaidViewDiagram: "View diagram",
  mermaidExternal: "This diagram loads external content, so it renders only on request.",
  mermaidRender: "Render diagram",
  htmlPreview: "Preview (sandboxed)",
  htmlViewSource: "View source",
  htmlPreviewTitle: "HTML preview",
  htmlNavigated: "The preview tried to open another page and was closed.",
  imageBlocked: host => `Image from ${host} — open`,
  jumpToLatest: "Jump to latest",
  sourcesLabel: "Sources",
  partFailed: "This part could not be displayed.",
  dismiss: "Dismiss",
  notices: {
    cancelled: "Stopped.",
    superseded: "This reply was superseded by a newer one and stopped.",
    tool_timeout:
      "A tool ran past its time budget and the reply stopped — the action may have taken effect; verify before retrying.",
    audit_unavailable:
      "Storage was unavailable, so the reply stopped to keep the action record complete. Try again shortly.",
    shutdown: "The server restarted and the reply stopped.",
    internal: "The reply stopped on an internal error.",
    client_gone: "The connection dropped, so the reply stopped here.",
    max_rounds: "The reply reached its step limit.",
    length: "The reply reached the output limit and was cut off.",
    content_filter: "The provider's content filter cut the reply short.",
    outcome_unknown:
      "The connection broke and the outcome is unknown; reopen the conversation to check before resending."
  },
  unknownNotice: code => `The reply stopped (${code}).`,
  errors: {
    send_rejected: "The message was not sent.",
    send_never_landed: "The message did not reach the server; it is back in the input.",
    session_load_failed: "The conversation could not be loaded.",
    interaction_failed: "The answer did not go through; try again.",
    interaction_stale: "That card no longer waits for an answer.",
    cancel_failed: "The stop request failed; the connection was dropped instead.",
    compact_failed: "The context could not be compacted.",
    delete_failed: "The conversation could not be deleted.",
    model_unavailable: "The model you chose is no longer offered; pick another and try again.",
    protocol_mismatch: "The server speaks a different protocol version; update the page or the app."
  },
  serverErrors: {
    not_configured: "The assistant is off, or no model is configured for it.",
    model_unavailable: "The chosen model is no longer offered.",
    session_busy: "A reply is still running in this conversation.",
    stale_interaction: "This card was already answered, or its reply ended.",
    shutting_down: "The server is shutting down; try again in a moment.",
    storage_unavailable: "Storage is unavailable for the moment; try again shortly.",
    storage_error: "Storage refused the request.",
    unreadable_session: "This conversation's record cannot be read.",
    memory_full: "Memory is full: retire some entries, or raise the cap.",
    unauthenticated: "You are not signed in, or the sign-in expired.",
    payload_too_large: "The request is too large.",
    invalid_request: "The server could not make sense of the request.",
    unsupported_media_type: "The server does not read a request in this form.",
    not_found: "It does not exist, or no longer does.",
    cancelled: "The reply was stopped before it began.",
    config_conflict: "The configuration was changed meanwhile; look at it again.",
    invalid_tools: "The assistant's tools are set up wrongly.",
    host_unavailable: "The application could not decide on the request; try again shortly.",
    internal: "The server failed unexpectedly."
  },
  builtinTools: {
    ask_question: {
      label: "Ask you",
      doing: "Preparing a question…",
      done: "Asked you"
    },
    load_tool_group: {
      label: "Prepare tools",
      doing: "Preparing tools…",
      done: "Prepared tools"
    },
    remember: {
      label: "Remember",
      doing: "Remembering…",
      done: "Remembered it"
    },
    forget_memory: {
      label: "Forget",
      doing: "Forgetting…",
      done: "Forgot it"
    }
  }
};

export const zhCN: AssistantLocale = {
  assistantTitle: "AI 助手",
  newSession: "新对话",
  sessions: "历史对话",
  sessionsEmpty: "暂无历史对话",
  sessionsFailed: "历史对话加载失败。",
  sessionsRetry: "重试",
  sessionsMore: "加载更多",
  sessionRunning: "正在回复",
  sessionUntitled: "未命名对话",
  deleteSession: "删除对话",
  confirmDelete: "再次点击以删除",
  emptyTitle: "有什么可以帮您？",
  loadingSession: "正在加载对话…",
  composerPlaceholder: "输入消息",
  composerPlaceholderApproval: "想改动这次操作，直接在这里说",
  composerPlaceholderOff: "助手尚未启用。",
  send: "发送",
  queueSend: "本轮回复结束后发送",
  sendAnswer: "不执行，按这里说的改",
  stop: "停止生成",
  stopping: "正在停止…",
  queuedLabel: "待发送",
  removeQueued: "移除待发送消息",
  attachImage: "添加图片",
  removeImage: "移除图片",
  composerHints: {
    imagesUnsupported: "当前模型不支持图片。",
    tooManyImages: max => max === 0 ? "此处不支持图片。" : `每条消息最多 ${max} 张图片。`,
    imageTooLarge: maxMegabytes => `部分图片压缩后仍超过 ${maxMegabytes} MB。`,
    imageUnreadable: "部分图片无法读取。",
    messageTooLong: (length, max) => `消息长度为 ${length} 字，超过 ${max} 字的上限。`
  },
  attachmentAlt: ordinal => `附件 ${ordinal}`,
  thinking: "正在思考…",
  reasoningLabel: "思考过程",
  retrying: (attempt, maxAttempts, reason) => `${reason}，正在重试（${attempt}/${maxAttempts}）…`,
  failureClasses: {
    context_overflow: "对话超出模型的上下文长度",
    rate_limited: "模型服务正在限流",
    overloaded: "模型服务繁忙",
    server_error: "模型服务内部出错",
    timeout: "模型服务响应超时",
    network: "无法连接模型服务",
    authentication: "模型服务拒绝了 API Key",
    permission_denied: "模型服务拒绝访问",
    quota_exceeded: "模型服务额度已用尽",
    invalid_request: "模型服务拒绝了请求",
    content_filtered: "模型服务的内容审核拦截了请求",
    empty_response: "模型没有返回内容",
    truncated: "回复被截断",
    other: "模型服务请求失败"
  },
  unsavedTurns: {
    commit_pending: "本轮回复尚未保存，服务端仍在重试。",
    commit_failed: "本轮回复未能保存，再次打开对话时可能看不到。"
  },
  observing: "本对话有一轮回复正在进行，完成后将显示在此处。",
  toolStates: {
    input_streaming: "准备中",
    input_available: "正在执行",
    approval_requested: "等您确认",
    approval_responded: "正在执行",
    output_available: "已执行",
    output_error: "没有成功",
    output_denied: "没有执行",
    output_unknown: "结果未知",
    not_executed: "未执行"
  },
  questionAnswered: "已回答",
  unknownOutcome: "可能已经生效，请核对后再决定是否重试。",
  callUnderWay: label => `${label}…`,
  callSeparator: "，",
  callEnding: state => `（${state}）`,
  resultSeparator: " · ",
  toolInput: "参数",
  toolOutput: "结果",
  toolImageAlt: ordinal => `结果图片 ${ordinal}`,
  toolError: "错误",
  toolClipped: "内容过长，此处仅为部分。",
  interactionWaiting: {
    question: "等您回答",
    approval: "等您确认"
  },
  approve: "批准",
  deny: "拒绝",
  questionTitle: "助手需要您确认以下问题",
  questionMultiSelectBadge: "可多选",
  questionOtherOption: "其他（自行输入）",
  questionOtherPlaceholder: "请输入您的回答…",
  submitAnswers: "提交回答",
  answerTooLong: (bytes, max) => `回答过长（${bytes} / ${max} 字节）。`,
  denialTooLong: (bytes, max) => `用来答复确认的话过长（${bytes} / ${max} 字节）。`,
  compactionSeams: {
    summary: "较早的对话已压缩为摘要",
    truncate: "较早的对话已截断以适应上下文"
  },
  showSummary: "查看摘要",
  hideSummary: "收起摘要",
  contextGauge: (used, max, percent, estimated) => `${percent}% 上下文已用（${used} / ${max}${estimated ? "，估算" : ""}）`,
  contextGaugeCompactHint: " · 点击压缩",
  compactNow: "立即压缩",
  compactExplanation: "将较早的对话压缩为摘要，以释放上下文空间。压缩后助手仍保留关键结论。",
  compacting: "正在压缩上下文…",
  compactUnchanged: "暂无可压缩的内容。",
  modelPickerLabel: model => `选择模型（当前：${model}）`,
  modelPickerDefault: "默认",
  modelSwitcherOpen: "更改默认模型…",
  modelSwitcherTitle: "默认模型",
  modelSwitcherEmpty: "暂未配置任何模型供应商。",
  modelSwitcherReading: "正在读取模型供应商…",
  modelSwitcherUnreadable: "无法读取模型供应商。",
  modelSwitcherRefused: "默认模型未能更改。",
  modelSwitcherActive: "当前",
  modelSwitcherNeedsKey: "需配置 API Key",
  modelSwitcherNeedsEndpoint: "需配置地址",
  modelSwitcherNeedsModel: "需配置模型",
  copyMessage: "复制",
  copiedMessage: "已复制",
  askAgain: "重试",
  turnFailed: cause => `${cause}，回答中断了。`,
  codeCopy: "复制代码",
  codeCopied: "已复制",
  codeExpand: "展开代码",
  codeCollapse: "收起代码",
  mermaidRendering: "正在绘制图表…",
  mermaidFailed: "Mermaid 图表渲染失败，已显示源码。",
  mermaidEnlarge: "放大查看图表",
  mermaidPreviewTitle: "图表预览",
  mermaidZoomIn: "放大",
  mermaidZoomOut: "缩小",
  mermaidZoomFit: "适应窗口",
  mermaidClosePreview: "关闭预览",
  mermaidViewSource: "查看源码",
  mermaidViewDiagram: "查看图表",
  mermaidExternal: "该图表会加载外部内容，仅在您确认后渲染。",
  mermaidRender: "渲染图表",
  htmlPreview: "预览（沙箱）",
  htmlViewSource: "查看源码",
  htmlPreviewTitle: "HTML 预览",
  htmlNavigated: "预览尝试打开其他页面，已被关闭。",
  imageBlocked: host => `来自 ${host} 的图片，点击打开`,
  jumpToLatest: "回到最新",
  sourcesLabel: "来源",
  partFailed: "此部分内容无法显示。",
  dismiss: "关闭",
  notices: {
    cancelled: "已停止。",
    superseded: "本轮回复已被新的回复取代并停止。",
    tool_timeout: "工具执行超时，本轮回复已中止；该操作可能已生效，请核实后再继续。",
    audit_unavailable: "存储暂时不可用。为保证操作记录完整，本轮回复已中止，请稍后重试。",
    shutdown: "服务重启，本轮回复已中止。",
    internal: "内部错误，本轮回复已中止。",
    client_gone: "连接已断开，回复在此中止。",
    max_rounds: "本轮回复已达到步数上限。",
    length: "回复达到输出上限，已被截断。",
    content_filter: "模型服务的内容审核截断了回复。",
    outcome_unknown: "连接中断，结果未知。请重新打开对话核对后，再决定是否重新发送。"
  },
  unknownNotice: code => `回复已中止（${code}）。`,
  errors: {
    send_rejected: "消息未能发送。",
    send_never_landed: "消息未送达服务端，已放回输入框。",
    session_load_failed: "对话加载失败。",
    interaction_failed: "回答未能送达，请重试。",
    interaction_stale: "该卡片已不再等待回答。",
    cancel_failed: "停止请求失败，已改为断开连接。",
    compact_failed: "上下文压缩失败。",
    delete_failed: "对话删除失败。",
    model_unavailable: "所选模型已不再提供，请重新选择后再试。",
    protocol_mismatch: "服务端的协议版本不同，请刷新页面或更新应用。"
  },
  serverErrors: {
    not_configured: "助手尚未启用，或尚未配置可用的模型。",
    model_unavailable: "所选模型已不再提供。",
    session_busy: "该对话中仍有一条回复正在进行。",
    stale_interaction: "该卡片已回答，或其所在的回复已结束。",
    shutting_down: "服务端正在关闭，请稍后再试。",
    storage_unavailable: "存储暂时不可用，请稍后再试。",
    storage_error: "存储拒绝了本次请求。",
    unreadable_session: "该对话的记录无法读取。",
    memory_full: "记忆已满，请停用或删除部分条目，或提高上限。",
    unauthenticated: "尚未登录，或登录已过期。",
    payload_too_large: "请求内容过大。",
    invalid_request: "服务端无法理解本次请求。",
    unsupported_media_type: "服务端不接受此种格式的请求。",
    not_found: "所请求的内容不存在，或已被删除。",
    cancelled: "回复在开始前已被停止。",
    config_conflict: "配置已被他人更改，请重新查看。",
    invalid_tools: "助手的工具配置有误。",
    host_unavailable: "应用暂时无法处理本次请求，请稍后再试。",
    internal: "服务端发生意外错误。"
  },
  builtinTools: {
    ask_question: {
      label: "向您提问",
      doing: "正在准备问题…",
      done: "向您提了问"
    },
    load_tool_group: {
      label: "准备工具",
      doing: "正在准备工具…",
      done: "准备了工具"
    },
    remember: {
      label: "写入记忆",
      doing: "正在写入记忆…",
      done: "写入了记忆"
    },
    forget_memory: {
      label: "删除记忆",
      doing: "正在删除记忆…",
      done: "删除了记忆"
    }
  }
};

/**
 * The shipped locale packs.
 */
export const locales = { en, zhCN };
