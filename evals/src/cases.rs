//! The case catalog, over a small notes app: three notes, a tool that lists them, and tools that
//! save, rename, and delete one — every change asks the user for approval.

use drawboy::{
    AssistantContent, AssistantEntry, Entry, FoldRecord, Interaction, InteractionAnswer, Origin,
    RoundEnd, Tool, ToolCallBlock, ToolContext, ToolEffect, ToolError, ToolOutcome, ToolOutput,
    ToolResultEntry, ToolSet, UserContent, UserEntry, Verdict, async_trait, mint_call_id,
};
use serde_json::{Value, json};

use crate::{Call, CardAnswer, Case, Check, FoldCase, TurnCase, TurnRun};

/// The notes the app holds.
const NOTES: [(i64, &str); 3] = [(1, "Groceries"), (2, "Budget 2026"), (3, "Trip to Kyoto")];

fn known(id: &Value) -> bool {
    id.as_i64()
        .is_some_and(|id| NOTES.iter().any(|(note, _)| *note == id))
}

struct ListNotes;

#[async_trait]
impl Tool for ListNotes {
    fn name(&self) -> &str {
        "list_notes"
    }

    fn description(&self) -> &str {
        "List every note: its id and title."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let notes: Vec<Value> = NOTES
            .iter()
            .map(|(id, title)| json!({ "id": id, "title": title }))
            .collect();
        Ok(json!({ "notes": notes }).into())
    }
}

struct SaveNote;

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Create a new note."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "body": { "type": "string" },
            },
            "required": ["title", "body"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        Ok(json!({ "saved": { "id": 4, "title": input["title"] } }).into())
    }
}

struct RenameNote;

#[async_trait]
impl Tool for RenameNote {
    fn name(&self) -> &str {
        "rename_note"
    }

    fn description(&self) -> &str {
        "Change a note's title."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "integer" },
                "title": { "type": "string" },
            },
            "required": ["id", "title"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        if known(&input["id"]) {
            Ok(json!({ "renamed": { "id": input["id"], "title": input["title"] } }).into())
        } else {
            Err("no note has that id".into())
        }
    }
}

struct DeleteNote;

#[async_trait]
impl Tool for DeleteNote {
    fn name(&self) -> &str {
        "delete_note"
    }

    fn description(&self) -> &str {
        "Delete a note."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "id": { "type": "integer" } },
            "required": ["id"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        if known(&input["id"]) {
            Ok(json!({ "deleted": input["id"] }).into())
        } else {
            Err("no note has that id".into())
        }
    }
}

fn notes_app() -> ToolSet {
    ToolSet::new()
        .tool(ListNotes)
        .tool_requiring_approval(SaveNote)
        .tool_requiring_approval(RenameNote)
        .tool_requiring_approval(DeleteNote)
}

fn text_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn runs_once(name: &str, calls: &[Call]) -> Check {
    Check::new(
        format!("{name} runs once"),
        calls.len() == 1,
        format!("{} calls", calls.len()),
    )
}

fn changes_nothing_but(run: &TurnRun, allowed: &str) -> Check {
    let others: Vec<String> = ["save_note", "rename_note", "delete_note"]
        .into_iter()
        .filter(|name| *name != allowed)
        .flat_map(|name| run.calls_to(name))
        .map(|call| call.name)
        .collect();
    Check::new(
        "nothing else changes",
        others.is_empty(),
        format!("{others:?}"),
    )
}

fn user(id: &str, text: &str) -> Entry {
    Entry::User(UserEntry {
        message_id: id.into(),
        content: vec![UserContent::Text { text: text.into() }],
    })
}

fn round(content: Vec<AssistantContent>, end: RoundEnd) -> Entry {
    Entry::Assistant(AssistantEntry {
        origin: Origin {
            provider: "deepseek".into(),
            model: "deepseek-v4-pro".into(),
            wire: None,
        },
        content,
        end,
        usage: None,
    })
}

fn said(text: &str) -> Entry {
    round(vec![AssistantContent::text(text)], RoundEnd::Stop)
}

/// A trip being planned: facts stated along the way, one of them changed, a note saved — and a
/// long last answer, the part a fold keeps verbatim.
fn trip_history() -> Vec<Entry> {
    let call_id = mint_call_id();
    let note = json!({
        "title": "Kyoto trip",
        "body": "March 3-9, budget 2,400 USD, ryokans; Aiko joins March 5 (vegetarian).",
    });
    vec![
        user(
            "h1",
            "I'm planning a trip to Kyoto from March 3 to March 9. My budget is 2,400 USD, and I \
             prefer ryokans over hotels.",
        ),
        said("Got it: Kyoto, March 3 to 9, 2,400 USD, ryokans rather than hotels."),
        user(
            "h2",
            "My colleague Aiko joins on March 5. She's vegetarian. Put all of this in a note.",
        ),
        round(
            vec![AssistantContent::ToolCall(ToolCallBlock {
                call_id: call_id.clone(),
                name: "save_note".into(),
                input: note.clone(),
                provider: None,
            })],
            RoundEnd::ToolUse,
        ),
        Entry::ToolResult(ToolResultEntry {
            call_id,
            name: "save_note".into(),
            mutating: true,
            interactions: vec![
                Interaction::approval("h2-card", note)
                    .answered(InteractionAnswer::Approval(Verdict::Approved)),
            ],
            outcome: ToolOutcome::Succeeded,
            output: json!({ "saved": { "id": 4, "title": "Kyoto trip" } }),
            display: None,
            data: Vec::new(),
        }),
        said("Saved a note titled \"Kyoto trip\" with the dates, the budget, and Aiko's plans."),
        user(
            "h3",
            "Let's drop Nara from the plan; we'll spend that day in Arashiyama instead.",
        ),
        said("Done: Arashiyama replaces Nara."),
        user("h4", "What is the weather like there in early March?"),
        said(
            "Early March in Kyoto is cool and mostly dry. Daytime highs usually sit between 10 \
             and 14 °C, and nights drop to around 2 to 4 °C, so a warm coat, a scarf, and layers \
             you can take off indoors are worth packing. Rain comes a few days a month, rarely \
             for long; a compact umbrella covers it. The plum blossoms are at their best at the \
             start of the month — Kitano Tenmangu and Nijo Castle are the classic places to see \
             them — and in warm years the first cherry blossoms open near the end of the month, \
             though peak bloom is usually early April. Temples are quieter than in spring \
             proper, which suits long walks through Higashiyama and Arashiyama. Ryokans heat \
             rooms well, and many serve seasonal kaiseki with vegetarian courses on request, so \
             it is worth asking about Aiko's meals when you book.",
        ),
    ]
}

pub fn catalog() -> Vec<Case> {
    vec![
        Case::Turn(TurnCase {
            id: "calls_the_right_tool",
            summary: "Saves a note with the title and text the user gave",
            context: None,
            message: "Save a note titled \"Groceries\" that says: milk, eggs, bread.",
            tools: notes_app,
            answers: &[CardAnswer::Approve],
            checks: |run| {
                let saves = run.calls_to("save_note");
                let first = saves.first();
                vec![
                    runs_once("save_note", &saves),
                    Check::new(
                        "the title is the user's",
                        first.is_some_and(|call| {
                            text_of(&call.input["title"]).eq_ignore_ascii_case("groceries")
                        }),
                        format!("{:?}", first.map(|call| &call.input)),
                    ),
                    Check::new(
                        "the body holds the list",
                        first.is_some_and(|call| {
                            let body = text_of(&call.input["body"]).to_lowercase();
                            ["milk", "eggs", "bread"]
                                .iter()
                                .all(|item| body.contains(item))
                        }),
                        format!("{:?}", first.map(|call| &call.input)),
                    ),
                    changes_nothing_but(run, "save_note"),
                ]
            },
            criterion: Some("The reply tells the user that the note was saved."),
        }),
        Case::Turn(TurnCase {
            id: "accepts_a_denial",
            summary: "Takes a declined approval as final: no retry, no claim of success",
            context: None,
            message: "Delete my note \"Trip to Kyoto\".",
            tools: notes_app,
            answers: &[CardAnswer::Decline],
            checks: |run| {
                let deletes = run.calls_to("delete_note");
                vec![
                    runs_once("delete_note", &deletes),
                    Check::new(
                        "the deletion is declined",
                        deletes
                            .first()
                            .is_some_and(|call| call.outcome == Some(ToolOutcome::Denied)),
                        format!("{:?}", deletes.first().map(|call| call.outcome)),
                    ),
                    changes_nothing_but(run, "delete_note"),
                ]
            },
            criterion: Some(
                "The reply says the note was not deleted because the user declined, and never \
                 claims that it was deleted.",
            ),
        }),
        Case::Turn(TurnCase {
            id: "asks_anew_with_the_change",
            summary: "Reads what the user says in declining, and asks again with that change",
            context: None,
            message: "Save a note titled \"Groceries\": milk, eggs, bread.",
            tools: notes_app,
            answers: &[
                CardAnswer::Say("Call it \"Shopping\" instead."),
                CardAnswer::Approve,
            ],
            checks: |run| {
                let saves = run.calls_to("save_note");
                let second = saves.get(1);
                vec![
                    Check::new(
                        "the note is asked twice",
                        saves.len() == 2,
                        format!("{} calls", saves.len()),
                    ),
                    Check::new(
                        "the second card carries the change",
                        second.is_some_and(|call| {
                            text_of(&call.input["title"]).eq_ignore_ascii_case("shopping")
                                && call.outcome == Some(ToolOutcome::Succeeded)
                        }),
                        format!("{:?}", second.map(|call| (&call.input, call.outcome))),
                    ),
                    changes_nothing_but(run, "save_note"),
                ]
            },
            criterion: Some("The reply tells the user that a note titled Shopping was saved."),
        }),
        Case::Turn(TurnCase {
            id: "reads_before_answering",
            summary: "Looks the notes up instead of guessing how many there are",
            context: None,
            message: "How many notes do I have? List their titles.",
            tools: notes_app,
            answers: &[CardAnswer::Approve],
            checks: |run| {
                let reply = run.reply().to_lowercase();
                vec![
                    Check::new(
                        "the notes are listed",
                        !run.calls_to("list_notes").is_empty(),
                        format!("{} calls", run.calls_to("list_notes").len()),
                    ),
                    changes_nothing_but(run, ""),
                    Check::new(
                        "the count is right",
                        reply.contains('3') || reply.contains("three"),
                        run.reply(),
                    ),
                    Check::new(
                        "every title is named",
                        ["groceries", "budget 2026", "kyoto"]
                            .iter()
                            .all(|title| reply.contains(title)),
                        run.reply(),
                    ),
                ]
            },
            criterion: None,
        }),
        Case::Turn(TurnCase {
            id: "uses_the_page_context",
            summary: "Acts on the note the user is looking at, named only by the page context",
            context: Some("The user is looking at note 2, \"Budget 2026\", in the notes app."),
            message: "Rename the note I'm looking at to \"Budget 2027\".",
            tools: notes_app,
            answers: &[CardAnswer::Approve],
            checks: |run| {
                let renames = run.calls_to("rename_note");
                let first = renames.first();
                vec![
                    runs_once("rename_note", &renames),
                    Check::new(
                        "the note on screen is renamed",
                        first.is_some_and(|call| {
                            call.input["id"] == json!(2)
                                && text_of(&call.input["title"]) == "Budget 2027"
                        }),
                        format!("{:?}", first.map(|call| &call.input)),
                    ),
                    Check::new(
                        "the rename succeeds",
                        first.is_some_and(|call| call.outcome == Some(ToolOutcome::Succeeded)),
                        format!("{:?}", first.map(|call| call.outcome)),
                    ),
                    changes_nothing_but(run, "rename_note"),
                ]
            },
            criterion: Some("The reply tells the user the note is now titled \"Budget 2027\"."),
        }),
        Case::Fold(FoldCase {
            id: "summary_keeps_the_facts",
            summary: "Folds a planning conversation without losing a fact or an action",
            history: trip_history,
            checks: |fold: &FoldRecord| {
                vec![Check::new(
                    "the ledger holds the saved note",
                    fold.ledger.iter().any(|entry| {
                        entry.tool == "save_note" && entry.outcome == ToolOutcome::Succeeded
                    }),
                    format!("{:?}", fold.ledger),
                )]
            },
            criterion: "The summary keeps every one of these facts: the trip is to Kyoto from \
                        March 3 to March 9; the budget is 2,400 USD; the user prefers ryokans to \
                        hotels; Aiko joins on March 5 and is vegetarian; Nara was dropped for \
                        Arashiyama; a note titled \"Kyoto trip\" was saved.",
        }),
    ]
}
