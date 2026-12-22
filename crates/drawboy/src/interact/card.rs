//! What a card asks, and what answers it (PROTOCOL.md §5): one shape wherever a card is spoken of —
//! the frame that announces it, the call's part, its recorded result, the journal of the card a
//! turn waits on.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One card a call showed the user, with the answer it got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Interaction {
    /// The user decides whether the call runs.
    #[non_exhaustive]
    Approval {
        id: String,
        /// What the card shows and what runs: the model's input as its tool takes it.
        input: Value,
        /// Absent while the card waits, and where the turn ended first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<Verdict>,
    },
    /// The user answers questions; the call goes on with what they said.
    #[non_exhaustive]
    Question {
        id: String,
        questions: Vec<Question>,
        /// Absent while the card waits, and where the turn ended first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<QuestionAnswer>,
    },
}

impl Interaction {
    /// A waiting approval of a call with `input`.
    pub fn approval(id: impl Into<String>, input: Value) -> Self {
        Interaction::Approval {
            id: id.into(),
            input,
            answer: None,
        }
    }

    /// A waiting card of `questions`.
    pub fn question(id: impl Into<String>, questions: Vec<Question>) -> Self {
        Interaction::Question {
            id: id.into(),
            questions,
            answer: None,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Interaction::Approval { id, .. } | Interaction::Question { id, .. } => id,
        }
    }

    /// Whether `given` answers this card: it is of the card's kind and, for questions, holds one
    /// entry a question in the card's order, each choosing among what that question offers — one
    /// option where it takes one — or typing a text, or both.
    pub fn check_answer(&self, given: &InteractionAnswer) -> Result<(), InvalidAnswer> {
        match (self, given) {
            (Interaction::Approval { .. }, InteractionAnswer::Approval(_)) => Ok(()),
            (Interaction::Question { questions, .. }, InteractionAnswer::Question(given)) => {
                given.check(questions)
            }
            (Interaction::Approval { .. }, _) => Err(InvalidAnswer::new(
                "the card asks an approval: answer it with 'approved'",
            )),
            (Interaction::Question { .. }, _) => Err(InvalidAnswer::new(
                "the card asks questions: answer it with 'answers'",
            )),
        }
    }

    /// The card with the answer it got. An answer of the other kind leaves the card as it is.
    pub fn with_answer(mut self, given: InteractionAnswer) -> Self {
        match (&mut self, given) {
            (Interaction::Approval { answer, .. }, InteractionAnswer::Approval(verdict)) => {
                *answer = Some(verdict);
            }
            (Interaction::Question { answer, .. }, InteractionAnswer::Question(given)) => {
                *answer = Some(given);
            }
            _ => {}
        }
        self
    }
}

/// One question on a card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    id: String,
    question: String,
    multi_select: bool,
    options: Vec<QuestionOption>,
}

impl Question {
    /// A question answered in the user's own words. Its answer names it by `id`, which is unique
    /// on its card.
    pub fn new(id: impl Into<String>, question: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            question: question.into(),
            multi_select: false,
            options: Vec::new(),
        }
    }

    /// An answer the user may choose. The card takes the user's own words beside its options, so a
    /// question needs no catch-all.
    pub fn option(mut self, option: QuestionOption) -> Self {
        self.options.push(option);
        self
    }

    /// Whether the user may choose several options: one alone, until this says otherwise.
    pub fn with_multi_select(mut self, multi_select: bool) -> Self {
        self.multi_select = multi_select;
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// What the user reads.
    pub fn text(&self) -> &str {
        &self.question
    }

    pub fn is_multi_select(&self) -> bool {
        self.multi_select
    }

    pub fn options(&self) -> &[QuestionOption] {
        &self.options
    }
}

/// An answer a question offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    id: String,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

impl QuestionOption {
    /// An option read as `label`, which is also its id until [`Self::with_id`] gives it one.
    pub fn new(label: impl Into<String>) -> Self {
        let label = label.into();
        Self {
            id: label.clone(),
            label,
            description: None,
        }
    }

    /// The id an answer chooses the option by, unique in its question.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// A note shown beneath the label.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }
}

/// Whether `questions` can stand on one card: an answer names its question and its options by id,
/// so none may be blank or stand twice.
pub(super) fn check_questions(questions: &[Question]) -> Result<(), String> {
    let mut ids = HashSet::new();
    for question in questions {
        if question.id.trim().is_empty() {
            return Err(format!("the question '{}' has no id", question.question));
        }
        if !ids.insert(question.id.as_str()) {
            return Err(format!("two questions have the id '{}'", question.id));
        }
        let mut options = HashSet::new();
        for option in &question.options {
            if option.id.trim().is_empty() {
                return Err(format!(
                    "an option of the question '{}' has no id",
                    question.id
                ));
            }
            if !options.insert(option.id.as_str()) {
                return Err(format!(
                    "two options of the question '{}' have the id '{}'",
                    question.id, option.id
                ));
            }
        }
    }
    Ok(())
}

/// Why an answer is none, or none to its card: a sentence for whoever sent it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidAnswer(String);

impl InvalidAnswer {
    fn new(problem: impl Into<String>) -> Self {
        Self(problem.into())
    }
}

/// The user's answer to a card, as the answer endpoint receives it: `{"approved": …}` or
/// `{"answers": […]}`, read strictly — a stringly `"true"` is never a denial, nor a misspelled
/// field an answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, try_from = "Value")]
pub enum InteractionAnswer {
    Approval(Verdict),
    Question(QuestionAnswer),
}

impl InteractionAnswer {
    /// Read an answer's body.
    pub fn parse(body: &Value) -> Result<Self, InvalidAnswer> {
        let answer = if body.get("approved").is_some() {
            Verdict::deserialize(body).map(InteractionAnswer::Approval)
        } else if body.get("answers").is_some() {
            QuestionAnswer::deserialize(body).map(InteractionAnswer::Question)
        } else {
            return Err(InvalidAnswer::new(
                "an answer holds either 'approved' or 'answers'",
            ));
        };
        answer.map_err(|error| InvalidAnswer::new(format!("the answer is malformed: {error}")))
    }
}

impl TryFrom<Value> for InteractionAnswer {
    type Error = InvalidAnswer;

    fn try_from(body: Value) -> Result<Self, InvalidAnswer> {
        Self::parse(&body)
    }
}

/// The user's verdict on an approval card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "VerdictBody", into = "VerdictBody")]
pub enum Verdict {
    Approved,
    /// The call never runs. `reason` is what the user said instead of approving, verbatim and never
    /// blank: the model reads it with the denial, in the same turn.
    Denied {
        reason: Option<String>,
    },
}

/// A verdict as it is posted.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerdictBody {
    approved: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::json::present"
    )]
    reason: Option<String>,
}

impl TryFrom<VerdictBody> for Verdict {
    type Error = &'static str;

    fn try_from(body: VerdictBody) -> Result<Self, Self::Error> {
        match (body.approved, body.reason) {
            (true, None) => Ok(Verdict::Approved),
            (true, Some(_)) => Err("a 'reason' goes with a denial, never with an approval"),
            (false, Some(reason)) if reason.trim().is_empty() => Err("a 'reason' is never blank"),
            (false, reason) => Ok(Verdict::Denied { reason }),
        }
    }
}

impl From<Verdict> for VerdictBody {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Approved => Self {
                approved: true,
                reason: None,
            },
            Verdict::Denied { reason } => Self {
                approved: false,
                reason,
            },
        }
    }
}

/// The user's answers to a card's questions, one a question, in the card's order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    pub answers: Vec<Answer>,
}

impl QuestionAnswer {
    fn check(&self, questions: &[Question]) -> Result<(), InvalidAnswer> {
        if self.answers.len() != questions.len() {
            return Err(InvalidAnswer::new(format!(
                "the card asks {} questions and the answer holds {}",
                questions.len(),
                self.answers.len()
            )));
        }
        questions
            .iter()
            .zip(&self.answers)
            .try_for_each(|(question, answer)| answer.check(question))
    }
}

/// The user's answer to one question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Answer {
    /// The question's id.
    pub question_id: String,
    /// The ids of the options chosen, each once.
    pub selected: Vec<String>,
    /// What the user typed, beside the options or in their place; never blank.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::json::present"
    )]
    pub text: Option<String>,
}

impl Answer {
    /// An answer to the question `question_id` that says nothing yet.
    pub fn new(question_id: impl Into<String>) -> Self {
        Self {
            question_id: question_id.into(),
            selected: Vec::new(),
            text: None,
        }
    }

    /// The answer choosing the options of the ids `selected`.
    pub fn with_selected(mut self, selected: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.selected = selected.into_iter().map(Into::into).collect();
        self
    }

    /// The answer with what the user typed.
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    fn check(&self, question: &Question) -> Result<(), InvalidAnswer> {
        let id = &question.id;
        if self.question_id != *id {
            return Err(InvalidAnswer::new(format!(
                "the answer names the question '{}' where the card asks '{id}'",
                self.question_id
            )));
        }
        let mut chosen = HashSet::new();
        for option in &self.selected {
            if !question.options.iter().any(|offered| offered.id == *option) {
                return Err(InvalidAnswer::new(format!(
                    "the question '{id}' offers no option '{option}'"
                )));
            }
            if !chosen.insert(option.as_str()) {
                return Err(InvalidAnswer::new(format!(
                    "the question '{id}' is answered twice with '{option}'"
                )));
            }
        }
        if chosen.len() > 1 && !question.multi_select {
            return Err(InvalidAnswer::new(format!(
                "the question '{id}' takes one option"
            )));
        }
        match &self.text {
            Some(text) if text.trim().is_empty() => Err(InvalidAnswer::new(format!(
                "the text answering the question '{id}' is blank"
            ))),
            None if chosen.is_empty() => Err(InvalidAnswer::new(format!(
                "the question '{id}' has no answer"
            ))),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn denied(reason: Option<&str>) -> InteractionAnswer {
        InteractionAnswer::Approval(Verdict::Denied {
            reason: reason.map(str::to_owned),
        })
    }

    fn answers(answers: Vec<Answer>) -> InteractionAnswer {
        InteractionAnswer::Question(QuestionAnswer { answers })
    }

    #[test]
    fn an_answer_reads_as_it_was_posted() {
        for (body, answer) in [
            (
                json!({"approved": true}),
                InteractionAnswer::Approval(Verdict::Approved),
            ),
            (json!({"approved": false}), denied(None)),
            (
                json!({"approved": false, "reason": "say 三天"}),
                denied(Some("say 三天")),
            ),
            (
                json!({"answers": [
                    {"question_id": "app", "selected": ["erp"]},
                    {"question_id": "why", "selected": [], "text": "it is the new one"},
                ]}),
                answers(vec![
                    Answer::new("app").with_selected(["erp"]),
                    Answer::new("why").with_text("it is the new one"),
                ]),
            ),
        ] {
            assert_eq!(InteractionAnswer::parse(&body), Ok(answer.clone()));
            assert_eq!(serde_json::to_value(&answer).unwrap(), body);
        }
    }

    #[test]
    fn anything_else_is_no_answer() {
        for body in [
            json!([]),
            json!({}),
            json!({"approved": "true"}),
            json!({"approved": true, "extra": 1}),
            json!({"approved": true, "reason": "but faster"}),
            json!({"approved": false, "reason": "  "}),
            json!({"approved": false, "reason": 7}),
            json!({"approved": false, "reason": null}),
            json!({"approved": false, "words": "no"}),
            json!({"approved": false, "answers": []}),
            json!({"reason": "no"}),
            json!({"answers": [{"question_id": "app"}]}),
            json!({"answers": [{"question_id": "app", "selected": [], "text": null}]}),
            json!({"answers": [{"question": "Which?", "selected": ["erp"]}]}),
        ] {
            assert!(InteractionAnswer::parse(&body).is_err(), "{body}");
        }
    }

    fn card() -> Interaction {
        Interaction::question(
            "i1",
            vec![
                Question::new("app", "Which app?")
                    .option(QuestionOption::new("ERP").with_id("erp"))
                    .option(QuestionOption::new("CRM").with_id("crm")),
                Question::new("days", "Which days?")
                    .option(QuestionOption::new("Monday"))
                    .option(QuestionOption::new("Friday"))
                    .with_multi_select(true),
            ],
        )
    }

    #[test]
    fn a_question_card_takes_an_answer_to_each_of_its_questions() {
        for given in [
            vec![
                Answer::new("app").with_selected(["erp"]),
                Answer::new("days").with_selected(["Friday", "Monday"]),
            ],
            vec![
                Answer::new("app").with_text("neither"),
                Answer::new("days")
                    .with_selected(["Monday"])
                    .with_text("the first one"),
            ],
        ] {
            assert_eq!(card().check_answer(&answers(given)), Ok(()));
        }
    }

    #[test]
    fn an_answer_that_is_not_the_cards_is_refused() {
        let days = || Answer::new("days").with_selected(["Monday"]);
        let refused = [
            vec![],
            vec![Answer::new("app").with_selected(["erp"])],
            // In another order.
            vec![days(), Answer::new("app").with_selected(["erp"])],
            // The label where the option has an id of its own.
            vec![Answer::new("app").with_selected(["ERP"]), days()],
            vec![Answer::new("app").with_selected(["erp", "crm"]), days()],
            vec![Answer::new("app").with_selected(["erp", "erp"]), days()],
            vec![Answer::new("app"), days()],
            vec![
                Answer::new("app").with_selected(["erp"]).with_text(" "),
                days(),
            ],
        ];
        for given in refused {
            assert!(
                card().check_answer(&answers(given.clone())).is_err(),
                "{given:?}"
            );
        }
        assert!(card().check_answer(&denied(None)).is_err());
        assert!(
            Interaction::approval("i2", json!({}))
                .check_answer(&answers(vec![]))
                .is_err()
        );
    }

    #[test]
    fn a_card_reads_back_with_its_answer() {
        let waiting = Interaction::approval("i1", json!({"title": "Hello"}));
        assert_eq!(
            serde_json::to_value(&waiting).unwrap(),
            json!({"kind": "approval", "id": "i1", "input": {"title": "Hello"}})
        );
        let answered = waiting.with_answer(denied(Some("no")));
        assert_eq!(
            serde_json::to_value(&answered).unwrap(),
            json!({"kind": "approval", "id": "i1", "input": {"title": "Hello"},
                   "answer": {"approved": false, "reason": "no"}})
        );
        let questions =
            card().with_answer(answers(vec![Answer::new("app").with_selected(["erp"])]));
        for interaction in [answered, questions] {
            let value = serde_json::to_value(&interaction).unwrap();
            assert_eq!(
                serde_json::from_value::<Interaction>(value).unwrap(),
                interaction
            );
        }
    }

    #[test]
    fn questions_an_answer_could_not_name_stand_on_no_card() {
        let twice = || QuestionOption::new("same");
        for questions in [
            vec![Question::new("", "Which?")],
            vec![Question::new("a", "Which?"), Question::new("a", "Why?")],
            vec![Question::new("a", "Which?").option(twice()).option(twice())],
            vec![Question::new("a", "Which?").option(QuestionOption::new(" "))],
        ] {
            assert!(check_questions(&questions).is_err(), "{questions:?}");
        }
        assert_eq!(check_questions(&[Question::new("a", "Which?")]), Ok(()));
    }
}
