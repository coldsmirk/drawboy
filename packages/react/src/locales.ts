// The UI's fixed strings, per locale. English is the default; the zh-CN pack ships alongside
// (heddle's console vocabulary). Hosts pass one to <AssistantProvider locale={...}> — or a
// customized copy: the type is plain data, spread-and-override friendly.

import type { AbortReason, NoticeCode } from "@coldsmirk/drawboy-core";

/**
 * Every fixed string the components render.
 */
export interface AssistantLocale {
  assistantTitle: string;
  newSession: string;
  sessions: string;
  sessionsEmpty: string;
  deleteSession: string;
  emptyTitle: string;
  emptyDescription: string;
  composerPlaceholder: string;
  composerPlaceholderWithImages: string;
  send: string;
  stop: string;
  attachImage: string;
  removeImage: string;
  imageOnlyDropNote: string;
  thinking: string;
  reasoningLabel: string;
  waitingLabel: string;
  toolStates: {
    input_available: string;
    approval_requested: string;
    approval_responded: string;
    output_available: string;
    output_error: string;
    output_denied: string;
    interrupted: string;
  };
  toolInput: string;
  toolOutput: string;
  approvalTitle: string;
  approvalBadge: string;
  approvalExplanation: string;
  approve: string;
  deny: string;
  questionTitle: string;
  questionMultiSelectBadge: string;
  questionOtherOption: string;
  questionOtherPlaceholder: string;
  submitAnswers: string;
  compactionSeam: string;
  showSummary: string;
  hideSummary: string;
  contextGauge: (used: string, max: string, percent: number, estimated: boolean) => string;
  contextGaugeCompactHint: string;
  compactNow: string;
  compactExplanation: string;
  compacting: string;
  modelSwitcherTitle: string;
  modelSwitcherEmpty: string;
  modelSwitcherActive: string;
  modelSwitcherNeedsKey: string;
  copyMessage: string;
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
  copiedMessage: string;
  retryTurn: string;
  jumpToLatest: string;
  sourcesLabel: string;
  notices: Record<NoticeCode, string>;
  abortReasons: Record<AbortReason, string>;
  /**
   * Display names for the kit's built-in tools (ask_question, load_tool_group, remember,
   * forget_memory) — the fallback when the host's `tools` registry has no label for the name.
   */
  builtinToolLabels: Record<string, string>;
}

export const en: AssistantLocale = {
  assistantTitle: "AI assistant",
  newSession: "New conversation",
  sessions: "Conversations",
  sessionsEmpty: "No conversations yet",
  deleteSession: "Delete conversation",
  emptyTitle: "How can I help?",
  emptyDescription: "Ask anything — tools run with your approval.",
  composerPlaceholder: "Ask something… (Enter to send, Shift+Enter for a new line)",
  composerPlaceholderWithImages:
    "Ask something… (Enter to send, Shift+Enter for a new line; paste or drop images)",
  send: "Send",
  stop: "Stop generating",
  attachImage: "Attach image",
  removeImage: "Remove image",
  imageOnlyDropNote: "Only image files can be dropped here.",
  thinking: "Thinking…",
  reasoningLabel: "Reasoning",
  waitingLabel: "Thinking…",
  toolStates: {
    input_available: "Running",
    approval_requested: "Awaiting approval",
    approval_responded: "Approved",
    output_available: "Done",
    output_error: "Failed",
    output_denied: "Denied",
    interrupted: "Interrupted"
  },
  toolInput: "Input",
  toolOutput: "Result",
  approvalTitle: "Approval required",
  approvalBadge: "Pending",
  approvalExplanation:
    "The assistant wants to run this action. Approving executes it immediately; denying changes nothing.",
  approve: "Approve",
  deny: "Deny",
  questionTitle: "The assistant needs a few answers",
  questionMultiSelectBadge: "Multiple choice",
  questionOtherOption: "Other (type your own)",
  questionOtherPlaceholder: "Type your answer…",
  submitAnswers: "Submit answers",
  compactionSeam: "Earlier conversation compacted into a summary",
  showSummary: "Show summary",
  hideSummary: "Hide summary",
  contextGauge: (used, max, percent, estimated) => `Context ${used} / ${max} (${percent}%${estimated ? ", estimated" : ""})`,
  contextGaugeCompactHint: " · click to compact",
  compactNow: "Compact now",
  compactExplanation:
    "Compress the earlier conversation into a summary to free context space. Key conclusions are kept.",
  compacting: "Compacting context…",
  modelSwitcherTitle: "Switch model",
  modelSwitcherEmpty: "No providers configured yet.",
  modelSwitcherActive: "Active",
  modelSwitcherNeedsKey: "Needs API key",
  copyMessage: "Copy",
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
  copiedMessage: "Copied",
  retryTurn: "Retry",
  jumpToLatest: "Jump to latest",
  sourcesLabel: "Sources",
  notices: {
    delivered_interrupted:
      "Connection lost: the message reached the server and this turn was saved as interrupted; reopen the conversation to see the record.",
    turn_still_running:
      "Connection lost: the server is still processing this turn; reopen the conversation later to see the result.",
    outcome_unknown:
      "Network interrupted and the message state is unknown; after reconnecting, reopen the conversation to check before resending.",
    superseded: "This turn was superseded by a newer one and stopped.",
    stalled: "The model stopped responding and the turn was aborted.",
    tool_timeout:
      "A tool ran past its time budget; the turn was aborted — the action may have taken effect, verify before retrying.",
    audit_unavailable:
      "Storage was unavailable, so the turn stopped to keep the action record complete. Try again shortly."
  },
  abortReasons: {
    superseded: "Superseded by a newer turn",
    stalled: "Provider stalled",
    tool_timeout: "Tool timed out",
    audit_unavailable: "Storage unavailable"
  },
  builtinToolLabels: {
    ask_question: "Ask you",
    load_tool_group: "Load tool group",
    remember: "Remember",
    forget_memory: "Forget memory"
  }
};

export const zhCN: AssistantLocale = {
  assistantTitle: "AI 助手",
  newSession: "新对话",
  sessions: "历史对话",
  sessionsEmpty: "暂无历史对话",
  deleteSession: "删除对话",
  emptyTitle: "有什么可以帮你？",
  emptyDescription: "随时提问——工具操作会先经你确认。",
  composerPlaceholder: "问点什么…（Enter 发送，Shift+Enter 换行）",
  composerPlaceholderWithImages: "问点什么…（Enter 发送，Shift+Enter 换行；支持粘贴 / 拖入图片）",
  send: "发送",
  stop: "停止生成",
  attachImage: "添加图片",
  removeImage: "移除图片",
  imageOnlyDropNote: "对话仅支持拖入图片文件。",
  thinking: "正在思考…",
  reasoningLabel: "思考过程",
  waitingLabel: "正在思考…",
  toolStates: {
    input_available: "执行中",
    approval_requested: "待批准",
    approval_responded: "已批准",
    output_available: "完成",
    output_error: "失败",
    output_denied: "已拒绝",
    interrupted: "已中断"
  },
  toolInput: "参数",
  toolOutput: "结果",
  approvalTitle: "需要确认",
  approvalBadge: "待批准",
  approvalExplanation: "助手请求执行该操作。批准后立即执行，拒绝则不会有任何更改。",
  approve: "批准执行",
  deny: "拒绝",
  questionTitle: "助手想确认几个问题",
  questionMultiSelectBadge: "可多选",
  questionOtherOption: "其他（自行输入）",
  questionOtherPlaceholder: "输入你的回答…",
  submitAnswers: "提交回答",
  compactionSeam: "较早的对话已压缩为摘要",
  showSummary: "查看摘要",
  hideSummary: "收起摘要",
  contextGauge: (used, max, percent, estimated) => `上下文 ${used} / ${max}（${percent}%${estimated ? "，估算" : ""}）`,
  contextGaugeCompactHint: " · 点击压缩",
  compactNow: "立即压缩",
  compactExplanation: "将较早的对话压缩为摘要，释放上下文空间。压缩后助手仍记得关键结论。",
  compacting: "正在压缩上下文…",
  modelSwitcherTitle: "切换模型",
  modelSwitcherEmpty: "还没有配置任何提供商。",
  modelSwitcherActive: "当前",
  modelSwitcherNeedsKey: "需配置 Key",
  copyMessage: "复制",
  codeCopy: "复制代码",
  codeCopied: "已复制",
  codeExpand: "展开代码",
  codeCollapse: "收起代码",
  mermaidRendering: "图表绘制中…",
  mermaidFailed: "Mermaid 图表未能渲染，已显示源码。",
  mermaidEnlarge: "放大查看图表",
  mermaidPreviewTitle: "图表预览",
  mermaidZoomIn: "放大",
  mermaidZoomOut: "缩小",
  mermaidZoomFit: "适应窗口",
  mermaidClosePreview: "关闭预览",
  mermaidViewSource: "查看源码",
  mermaidViewDiagram: "查看图表",
  copiedMessage: "已复制",
  retryTurn: "重试",
  jumpToLatest: "回到最新",
  sourcesLabel: "来源",
  notices: {
    delivered_interrupted: "连接中断：消息已送达服务端，本回合已按中断保存；重新打开会话可查看记录。",
    turn_still_running: "连接中断：服务端仍在处理本回合，稍后重新打开会话可查看结果。",
    outcome_unknown: "网络中断，消息状态未知；恢复连接后请重新打开会话核对，避免重复发送。",
    superseded: "本回合已被更新的回合接管并停止。",
    stalled: "AI 服务响应停滞，本回合已中止。",
    tool_timeout: "工具执行超时，本回合已中止；该操作可能已生效，请核实后再继续。",
    audit_unavailable: "存储暂时不可用，为保证操作记录完整本回合已中止，请稍后重试。"
  },
  abortReasons: {
    superseded: "被新回合接管",
    stalled: "服务响应停滞",
    tool_timeout: "工具执行超时",
    audit_unavailable: "存储不可用"
  },
  builtinToolLabels: {
    ask_question: "向你提问",
    load_tool_group: "加载工具组",
    remember: "写入记忆",
    forget_memory: "遗忘记忆"
  }
};

/**
 * The shipped locale packs.
 */
export const locales = { en, zhCN };
