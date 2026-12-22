//! The memory tools with no memory behind them: what a host's own test of its `prepare` reads.

use drawboy::{Approval, Tool, ToolContext, ToolEffect, ToolSet};
use drawboy_host::{ForgetMemory, MemoryTools, Principal, Remember, TurnContext};
use serde_json::json;

fn turn() -> TurnContext {
    TurnContext::new(Principal::new("alice"), "s1")
}

#[test]
fn a_turn_made_by_hand_has_the_memory_tools_it_is_given() {
    assert!(turn().memory_tools().is_none());

    let turn = turn().with_memory_tools(MemoryTools::detached());
    let memory = turn.memory_tools().expect("given");
    let set = ToolSet::new().tool(memory.remember()).tool(memory.forget());
    let names: Vec<&str> = set.iter().map(Tool::name).collect();
    assert_eq!(names, [Remember::NAME, ForgetMemory::NAME]);
    for tool in set.iter() {
        assert_eq!(tool.effect(), ToolEffect::Mutating);
        assert_eq!(
            set.approval_for(tool.name(), &json!({})),
            Some(Approval::Required)
        );
    }
    set.check().expect("each can serve a turn");
}

#[tokio::test]
async fn a_detached_memory_tool_fails_and_says_that_nothing_was_changed() {
    let context = ToolContext::detached("call-1");
    let memory = MemoryTools::detached();
    let entry = json!({ "kind": "fact", "scope": "global", "content": "They work in Berlin." });
    let errors = [
        memory.remember().call(entry, &context).await.unwrap_err(),
        memory
            .forget()
            .call(json!({ "id": "m1" }), &context)
            .await
            .unwrap_err(),
    ];
    for error in errors {
        assert!(!error.is_unknown());
        assert_eq!(
            error.error(),
            &json!("no memory is kept here; nothing was changed")
        );
    }
}
