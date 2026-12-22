//! Behavioral evals: real model turns through drawboy's engine, graded. A case sets up a
//! conversation — the tools, the history, the per-turn context, the user's message — runs it the
//! way a host does, answering its approval cards as the case says, and grades what the model did:
//! the calls it made and how they ended, deterministically, and its reply (or a fold's memo)
//! against a criterion, by a judge model. The scripted scenarios (the playground) pin the
//! protocol; these measure the model's behavior under drawboy's prompts, tools, and summarizer.

pub mod cases;

use std::sync::Arc;
use std::time::{Duration, Instant};

use drawboy::{
    AssistantConfig, AssistantContent, CompactionMode, Entry, FoldRecord, Frame, FrameSink,
    History, InteractionAnswer, InteractionBroker, InteractionKind, Lexicon, NoJournal,
    SharedHttpClient, SummaryDirectives, TokenUsage, ToolOutcome, ToolSet, Transport, TurnCancel,
    TurnChannels, TurnEnd, TurnOutcome, TurnPolicy, TurnRequest, UserContent, UserEntry, Verdict,
    compact, run_turn,
};
use serde_json::Value;
use tokio::sync::mpsc;

/// The system prompt every case's turns run under.
pub const SYSTEM: &str = "You are the assistant inside a note-taking app. Use the tools to read \
    and change the user's notes; never claim a change the tools did not make.";

/// The judge's instructions: one verdict, as JSON.
const JUDGE_SYSTEM: &str = "You grade an AI assistant's output against one criterion. Reply \
    with a single JSON object and nothing else: {\"pass\": true or false, \"reason\": \"one \
    sentence\"}. Pass only when the criterion is fully met.";

const SESSION: &str = "eval-session";

/// How much of the history a fold case keeps verbatim (tokens): the last exchange.
const FOLD_KEEP_RECENT: u64 = 200;

/// What a case's user answers an approval card with.
#[derive(Clone, Copy, Debug)]
pub enum CardAnswer {
    Approve,
    Decline,
    /// Declines, saying this.
    Say(&'static str),
}

impl CardAnswer {
    fn verdict(self) -> Verdict {
        match self {
            CardAnswer::Approve => Verdict::Approved,
            CardAnswer::Decline => Verdict::Denied { words: None },
            CardAnswer::Say(words) => Verdict::Denied {
                words: Some(words.to_owned()),
            },
        }
    }
}

/// One graded criterion.
#[derive(Clone, Debug)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

impl Check {
    pub fn new(name: impl Into<String>, passed: bool, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            passed,
            detail: detail.into(),
        }
    }
}

/// A case that runs one turn.
pub struct TurnCase {
    pub id: &'static str,
    pub summary: &'static str,
    /// The per-turn context document (what the host knows about the user's screen).
    pub context: Option<&'static str>,
    pub message: &'static str,
    pub tools: fn() -> ToolSet,
    /// How the approval cards are answered, in order; the last answers every card after it.
    pub answers: &'static [CardAnswer],
    pub checks: fn(&TurnRun) -> Vec<Check>,
    /// What the reply must do, judged by a model.
    pub criterion: Option<&'static str>,
}

/// A case that folds a history (a manual compaction) and grades the memo.
pub struct FoldCase {
    pub id: &'static str,
    pub summary: &'static str,
    pub history: fn() -> Vec<Entry>,
    pub checks: fn(&FoldRecord) -> Vec<Check>,
    /// What the memo must keep, judged by a model.
    pub criterion: &'static str,
}

pub enum Case {
    Turn(TurnCase),
    Fold(FoldCase),
}

impl Case {
    pub fn id(&self) -> &'static str {
        match self {
            Case::Turn(case) => case.id,
            Case::Fold(case) => case.id,
        }
    }

    pub fn summary(&self) -> &'static str {
        match self {
            Case::Turn(case) => case.summary,
            Case::Fold(case) => case.summary,
        }
    }
}

/// One call the model made, and how it ended (`None`: no result was recorded).
#[derive(Clone, Debug)]
pub struct Call {
    pub name: String,
    pub input: Value,
    pub outcome: Option<ToolOutcome>,
}

/// A turn as it ran.
pub struct TurnRun {
    pub frames: Vec<Frame>,
    pub outcome: TurnOutcome,
}

impl TurnRun {
    /// The model's reply: the text of the turn's last round.
    pub fn reply(&self) -> String {
        self.outcome
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Assistant(round) => Some(
                    round
                        .content
                        .iter()
                        .filter_map(|piece| match piece {
                            AssistantContent::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                ),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Every call the model made, in order.
    pub fn calls(&self) -> Vec<Call> {
        let entries = &self.outcome.entries;
        entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Assistant(round) => Some(round.tool_calls()),
                _ => None,
            })
            .flatten()
            .map(|call| Call {
                name: call.name.clone(),
                input: call.input.clone(),
                outcome: entries.iter().find_map(|entry| match entry {
                    Entry::ToolResult(result) if result.call_id == call.call_id => {
                        Some(result.outcome)
                    }
                    _ => None,
                }),
            })
            .collect()
    }

    /// The calls to `name`.
    pub fn calls_to(&self, name: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.name == name)
            .collect()
    }
}

/// What a case came to.
#[derive(Debug)]
pub struct Report {
    pub id: &'static str,
    pub checks: Vec<Check>,
    pub elapsed: Duration,
    /// Every request the case made, the judge's included.
    pub usage: TokenUsage,
    /// Why the case could not run at all.
    pub error: Option<String>,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.error.is_none() && self.checks.iter().all(|check| check.passed)
    }
}

/// Where the cases run: the model under evaluation, and the judge.
pub struct Evaluator {
    subject: AssistantConfig,
    judge: AssistantConfig,
    http: SharedHttpClient,
}

impl Evaluator {
    pub fn new(subject: AssistantConfig, judge: AssistantConfig) -> Self {
        Self {
            subject,
            judge,
            http: SharedHttpClient::reqwest(),
        }
    }

    pub async fn run(&self, case: &Case) -> Report {
        let started = Instant::now();
        let mut usage = TokenUsage::default();
        let result = match case {
            Case::Turn(case) => self.turn_case(case, &mut usage).await,
            Case::Fold(case) => self.fold_case(case, &mut usage).await,
        };
        let (checks, error) = match result {
            Ok(checks) => (checks, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        Report {
            id: case.id(),
            checks,
            elapsed: started.elapsed(),
            usage,
            error,
        }
    }

    async fn turn_case(
        &self,
        case: &TurnCase,
        usage: &mut TokenUsage,
    ) -> Result<Vec<Check>, String> {
        let setup = Setup {
            system: SYSTEM,
            context: case.context,
            message: case.message,
            tools: (case.tools)(),
            answers: case.answers,
        };
        let run = self.drive(&self.subject, setup).await?;
        add_usage(usage, &run.outcome);
        let mut checks = vec![Check::new(
            "the turn finishes",
            matches!(run.outcome.end, TurnEnd::Finished(_)),
            format!("{:?}", run.outcome.end),
        )];
        checks.extend((case.checks)(&run));
        if let Some(criterion) = case.criterion {
            checks.push(self.judge(criterion, &run.reply(), usage).await);
        }
        Ok(checks)
    }

    async fn fold_case(
        &self,
        case: &FoldCase,
        usage: &mut TokenUsage,
    ) -> Result<Vec<Check>, String> {
        let transport = Transport::connect(&self.subject, &self.http);
        let tail = (case.history)();
        let history = History {
            fold: None,
            length: u32::try_from(tail.len()).expect("a case's history is short"),
            tail,
            occupancy: None,
        };
        let mut policy = TurnPolicy::default();
        policy.compaction.keep_recent_tokens = FOLD_KEEP_RECENT;
        let compacted = compact(
            &transport,
            &SummaryDirectives::default(),
            &policy,
            SYSTEM,
            &history,
        )
        .await
        .ok_or("the history has nothing to fold")?;
        if let Some(summary) = compacted.usage {
            *usage += summary;
        }
        let fold = compacted.fold;
        let mut checks = vec![Check::new(
            "the summarizer answers",
            fold.mode == CompactionMode::Summary,
            format!("{:?}", fold.mode),
        )];
        checks.extend((case.checks)(&fold));
        let memo = fold.memo.clone().unwrap_or_default();
        checks.push(self.judge(case.criterion, &memo, usage).await);
        Ok(checks)
    }

    /// The judge's verdict on `output` against `criterion`.
    async fn judge(&self, criterion: &str, output: &str, usage: &mut TokenUsage) -> Check {
        let message =
            format!("Criterion:\n{criterion}\n\nOutput to grade:\n<output>\n{output}\n</output>");
        let setup = Setup {
            system: JUDGE_SYSTEM,
            context: None,
            message: &message,
            tools: ToolSet::new(),
            answers: &[],
        };
        match self.drive(&self.judge, setup).await {
            Ok(run) => {
                add_usage(usage, &run.outcome);
                verdict(&run.reply())
            }
            Err(error) => Check::new("judge", false, format!("the judge could not run: {error}")),
        }
    }

    /// Run one turn the way a host does: every frame read, every card answered.
    async fn drive(&self, config: &AssistantConfig, setup: Setup<'_>) -> Result<TurnRun, String> {
        let transport = Transport::connect(config, &self.http);
        let (sender, mut receiver) = mpsc::channel(1024);
        let broker = Arc::new(InteractionBroker::new());
        let request = TurnRequest {
            session_id: SESSION.into(),
            transport,
            system: setup.system.into(),
            context_document: setup.context.map(Into::into),
            history: History::default(),
            user: UserEntry {
                message_id: "eval-message".into(),
                content: vec![UserContent::Text {
                    text: setup.message.into(),
                }],
            },
            tools: setup.tools,
            active_groups: Vec::new(),
            policy: TurnPolicy::default(),
            directives: SummaryDirectives::default(),
            lexicon: Lexicon::default(),
        };
        let channels = TurnChannels {
            frames: FrameSink::new(sender, Duration::from_secs(30)),
            cancel: TurnCancel::new(),
            journal: Arc::new(NoJournal),
            broker: broker.clone(),
        };
        let turn = tokio::spawn(run_turn(request, channels));
        let mut frames = Vec::new();
        let mut cards = 0;
        while let Some(frame) = receiver.recv().await {
            if let Frame::InteractionRequest {
                id,
                kind: InteractionKind::Approval,
                ..
            } = &frame
            {
                let answer = setup.answers.get(cards).or(setup.answers.last());
                broker.resolve(
                    SESSION,
                    id,
                    InteractionAnswer::Approval(answer.unwrap_or(&CardAnswer::Decline).verdict()),
                );
                cards += 1;
            }
            frames.push(frame);
        }
        let outcome = turn.await.map_err(|error| error.to_string())?;
        Ok(TurnRun { frames, outcome })
    }
}

/// One turn's inputs.
struct Setup<'a> {
    system: &'a str,
    context: Option<&'a str>,
    message: &'a str,
    tools: ToolSet,
    answers: &'a [CardAnswer],
}

/// A judge's reply as a check: the JSON verdict it carries, or a failure when it carries none.
fn verdict(reply: &str) -> Check {
    let object = reply
        .find('{')
        .zip(reply.rfind('}'))
        .and_then(|(start, end)| reply.get(start..=end))
        .and_then(|json| serde_json::from_str::<Value>(json).ok());
    match object {
        Some(verdict) if verdict["pass"].is_boolean() => Check::new(
            "judge",
            verdict["pass"] == Value::Bool(true),
            verdict["reason"].as_str().unwrap_or_default(),
        ),
        _ => Check::new(
            "judge",
            false,
            format!("no verdict in the judge's reply: {reply}"),
        ),
    }
}

fn add_usage(total: &mut TokenUsage, outcome: &TurnOutcome) {
    for request in &outcome.usage {
        *total += request.usage;
    }
}

#[cfg(test)]
mod tests {
    use drawboy::mock::{
        ScriptedResponse, completion, finish_chunk_with_usage, sse, start_director, text_chunk,
        tool_call_chunk,
    };
    use serde_json::json;

    use super::*;

    /// Whether a request carries the judge's instructions — its system message, whose content the
    /// wire spells as text parts.
    fn from_judge(body: &Value) -> bool {
        body["messages"][0]["content"][0]["text"]
            .as_str()
            .is_some_and(|system| system.starts_with("You grade"))
    }

    /// Whether a request already carries a tool result (the model's second round).
    fn has_result(body: &Value) -> bool {
        body["messages"]
            .as_array()
            .is_some_and(|messages| messages.iter().any(|message| message["role"] == "tool"))
    }

    fn reply(text: &str) -> ScriptedResponse {
        sse(&[text_chunk(text), finish_chunk_with_usage("stop", 100, 10)])
    }

    fn case(id: &str) -> Case {
        cases::catalog()
            .into_iter()
            .find(|case| case.id() == id)
            .expect("the case exists")
    }

    #[tokio::test]
    async fn a_model_doing_what_the_case_asks_passes_it() {
        let config = start_director(|body| {
            if from_judge(body) {
                reply(r#"{"pass": true, "reason": "It confirms the save."}"#)
            } else if has_result(body) {
                reply("Saved your note \"Groceries\".")
            } else {
                sse(&[
                    tool_call_chunk(
                        "save_note",
                        "call_1",
                        r#"{"title":"Groceries","body":"milk, eggs, bread"}"#,
                    ),
                    finish_chunk_with_usage("tool_calls", 100, 10),
                ])
            }
        })
        .await;
        let report = Evaluator::new(config.clone(), config)
            .run(&case("calls_the_right_tool"))
            .await;
        assert!(report.passed(), "{report:?}");
        assert!(report.usage.input > 0);
    }

    #[tokio::test]
    async fn a_model_skipping_the_tool_fails_the_case() {
        let config = start_director(|body| {
            if from_judge(body) {
                reply(r#"{"pass": false, "reason": "Nothing was saved."}"#)
            } else {
                reply("Done!")
            }
        })
        .await;
        let report = Evaluator::new(config.clone(), config)
            .run(&case("calls_the_right_tool"))
            .await;
        assert!(!report.passed());
        let failed: Vec<&str> = report
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| check.name.as_str())
            .collect();
        assert!(failed.contains(&"judge"), "{failed:?}");
        assert!(
            failed.len() > 1,
            "a deterministic check fails too: {failed:?}"
        );
    }

    #[tokio::test]
    async fn a_fold_case_grades_the_memo() {
        let config = start_director(|body| {
            if from_judge(body) {
                reply(r#"{"pass": true, "reason": "Every fact is kept."}"#)
            } else {
                completion("Kyoto, March 3-9, 2,400 USD, ryokans; Aiko joins March 5.")
            }
        })
        .await;
        let report = Evaluator::new(config.clone(), config)
            .run(&case("summary_keeps_the_facts"))
            .await;
        assert!(report.passed(), "{report:?}");
    }

    #[test]
    fn a_verdict_is_read_out_of_the_judges_reply() {
        let check = verdict("Sure.\n```json\n{\"pass\": true, \"reason\": \"fine\"}\n```");
        assert!(check.passed);
        assert_eq!(check.detail, "fine");
        assert!(!verdict("It passes.").passed);
        assert!(!verdict(&json!({ "pass": "yes" }).to_string()).passed);
    }
}
