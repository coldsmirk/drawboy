//! The model's own way to ask the user: the `ask_question` tool.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Question, QuestionOption};
use crate::tool::{Tool, ToolContext, ToolEffect, ToolError, ToolOutput};

/// The `ask_question` tool: clarifying questions on an interactive card. The answers come back as
/// the tool's output, so the model reads them exactly where it asked.
pub struct AskQuestion;

impl AskQuestion {
    pub const NAME: &'static str = "ask_question";
}

#[async_trait]
impl Tool for AskQuestion {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Ask the user one or more clarifying questions on an interactive card and wait for the \
         answers. Use it when a decision materially forks the work and guessing wrong would be \
         costly — not for questions you can answer with your read tools, and not for rhetorical \
         confirmation. Provide concrete options taken from real data where possible; the card \
         always adds a free-text choice on its own, so never add a catch-all option like \
         'other'."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "description": "All questions for this round, shown together on one card.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "description": "Question text (in the user's language), shown to the user verbatim.",
                            },
                            "options": {
                                "type": "array",
                                "description": "Concrete candidate answers; omit or [] for free-text only (a free-text choice is always added by the card).",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string", "minLength": 1, "description": "Option text shown to the user." },
                                        "description": { "type": "string", "description": "Optional secondary note shown under the label." },
                                    },
                                    "required": ["label"],
                                    "additionalProperties": false,
                                },
                            },
                            "multi_select": {
                                "type": "boolean",
                                "default": false,
                                "description": "true lets the user pick multiple options; false means single choice.",
                            },
                        },
                        "required": ["question"],
                        "additionalProperties": false,
                    },
                },
            },
            "required": ["questions"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    /// The shapes models habitually emit instead of the schema's: `multiSelect`, options as bare
    /// strings, and whitespace around labels. All lossless.
    fn prepare_input(&self, mut input: Value) -> Value {
        let Some(questions) = input.get_mut("questions").and_then(Value::as_array_mut) else {
            return input;
        };
        for question in questions.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(multi) = question.remove("multiSelect") {
                question.entry("multi_select").or_insert(multi);
            }
            if let Some(Value::String(text)) = question.get_mut("question") {
                *text = text.trim().to_owned();
            }
            if let Some(options) = question.get_mut("options").and_then(Value::as_array_mut) {
                for option in options.iter_mut() {
                    match option {
                        Value::String(label) => *option = json!({ "label": label.trim() }),
                        Value::Object(fields) => {
                            if let Some(Value::String(label)) = fields.get_mut("label") {
                                *label = label.trim().to_owned();
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        input
    }

    async fn call(&self, input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        // The engine validated the input against the schema before calling.
        let Asked { questions } = serde_json::from_value(input)
            .map_err(|error| ToolError::failed(format!("invalid questions: {error}")))?;
        let questions: Vec<Question> = questions
            .into_iter()
            .enumerate()
            .map(|(index, asked)| asked.on_card(index))
            .collect();
        let answers = context
            .ask(questions.clone())
            .await
            .map_err(|error| ToolError::failed(error.to_string()))?;
        let read: Vec<Value> = questions
            .iter()
            .zip(&answers)
            .map(|(question, answer)| as_read(question, answer))
            .collect();
        Ok(json!({ "answers": read }).into())
    }
}

/// The tool's input, as its schema has it.
#[derive(Deserialize)]
struct Asked {
    questions: Vec<AskedQuestion>,
}

#[derive(Deserialize)]
struct AskedQuestion {
    question: String,
    #[serde(default)]
    options: Vec<AskedOption>,
    #[serde(default)]
    multi_select: bool,
}

#[derive(Deserialize)]
struct AskedOption {
    label: String,
    description: Option<String>,
}

impl AskedQuestion {
    /// The question as its card holds it, in the place `index`: a card names what it asks by
    /// position, since the model gives no ids and reads none.
    fn on_card(self, index: usize) -> Question {
        let mut question = Question::new(format!("q{}", index + 1), self.question);
        if self.multi_select {
            question = question.multi_select();
        }
        for (index, asked) in self.options.into_iter().enumerate() {
            let mut option = QuestionOption::new(asked.label).with_id(format!("o{}", index + 1));
            if let Some(description) = asked.description {
                option = option.with_description(description);
            }
            question = question.option(option);
        }
        question
    }
}

/// An answer as the model reads it: the question's words, the labels chosen, what was typed.
fn as_read(question: &Question, answer: &Answer) -> Value {
    let chosen: Vec<&str> = question
        .options()
        .iter()
        .filter(|option| answer.selected.iter().any(|id| id == option.id()))
        .map(QuestionOption::label)
        .collect();
    let mut read = json!({ "question": question.text(), "selected": chosen });
    if let Some(text) = &answer.text {
        read["text"] = json!(text);
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_question_prepares_the_shapes_models_emit() {
        let prepared = AskQuestion.prepare_input(json!({
            "questions": [{
                "question": "  Which?  ",
                "multiSelect": true,
                "options": ["  erp ", {"label": " crm ", "description": "the CRM"}],
            }]
        }));
        assert_eq!(
            prepared,
            json!({
                "questions": [{
                    "question": "Which?",
                    "multi_select": true,
                    "options": [{"label": "erp"}, {"label": "crm", "description": "the CRM"}],
                }]
            })
        );
    }

    #[test]
    fn a_card_names_by_position_and_the_model_reads_words() {
        let asked: AskedQuestion = serde_json::from_value(json!({
            "question": "Which?",
            "options": [{"label": "erp"}, {"label": "erp", "description": "the other"}],
        }))
        .unwrap();
        let question = asked.on_card(1);
        assert_eq!(question.id(), "q2");
        assert_eq!(
            question
                .options()
                .iter()
                .map(QuestionOption::id)
                .collect::<Vec<_>>(),
            ["o1", "o2"]
        );
        let answer = Answer::new("q2").selecting("o2").with_text("the new one");
        assert_eq!(
            as_read(&question, &answer),
            json!({"question": "Which?", "selected": ["erp"], "text": "the new one"})
        );
    }
}
