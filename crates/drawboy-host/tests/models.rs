//! The models an assistant answers with: an operator's providers, the models offered to users,
//! and the one a request names.

mod common;

use drawboy::mock::{ScriptedResponse, completion, start_mock};
use drawboy::{ApiKey, FinishReason, ModelSettings, ProviderKind};
use drawboy_host::{
    ChatRequest, CompactError, CompactRequest, OfferDraft, ProviderDraft, ProviderError,
    SessionError, TurnRefusal,
};

use common::{Deployment, alice, converse, finish_of, reply, say, say_in, session_of};

#[tokio::test]
async fn the_environments_configuration_is_adopted_into_the_store() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let overview = assistant.providers().unwrap().overview().await.unwrap();
    assert!(overview.enabled);
    assert_eq!(overview.active.as_deref(), Some("deepseek"));
    assert!(overview.providers[0].has_api_key);
    assert!(assistant.status().await.unwrap().enabled);
}

#[tokio::test]
async fn a_stored_key_never_travels_to_another_endpoint() {
    let (_stored, config) = start_mock(Vec::new()).await;
    let (elsewhere, elsewhere_config) = start_mock(vec![completion("OK")]).await;
    let assistant = Deployment::default().replica(&config);
    let draft = {
        let mut draft = ProviderDraft::new(ProviderKind::Deepseek);
        draft.base_url = elsewhere_config.base_url().unwrap().to_owned();
        draft
    };
    let test = assistant
        .providers()
        .unwrap()
        .test(Some("deepseek"), &draft)
        .await
        .unwrap();
    assert!(!test.ok);
    assert_eq!(elsewhere.calls(), 0, "the stored key was not sent anywhere");
    assert!(matches!(
        assistant
            .providers()
            .unwrap()
            .save("deepseek", draft.clone())
            .await,
        Err(drawboy_host::ProviderError::Invalid(_))
    ));
    // With its own key the draft may go anywhere.
    let own = {
        let mut draft = draft;
        draft.api_key = Some("another-key".into());
        draft
    };
    assert!(
        assistant
            .providers()
            .unwrap()
            .test(Some("deepseek"), &own)
            .await
            .unwrap()
            .ok
    );
}

#[tokio::test]
async fn provider_settings_resolve_with_their_facts() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let saved = assistant
        .providers()
        .unwrap()
        .save("deepseek", {
            let mut draft = ProviderDraft::new(ProviderKind::Deepseek);
            draft.base_url = config.base_url().unwrap().to_owned();
            draft.context_window = Some(64_000);
            draft
        })
        .await
        .unwrap();
    assert_eq!(saved.probe_error, None, "DeepSeek reports nothing to probe");
    let view = &saved.overview.providers[0];
    assert_eq!(view.profile.window, 64_000);
    assert_eq!(
        view.settings,
        ModelSettings {
            context_window: Some(64_000),
            ..ModelSettings::default()
        }
    );
    assert!(
        view.has_api_key,
        "the stored key stays for its own endpoint"
    );
}

fn offer(model: &str, label: &str) -> OfferDraft {
    let mut offer = OfferDraft::new("deepseek", model);
    offer.label = label.to_owned();
    offer
}

fn choosing(request: ChatRequest, model: &str) -> ChatRequest {
    let mut request = request;
    request.model = Some(model.to_owned());
    request
}

/// A compaction of the session, for `model`.
fn folding(session_id: &str, model: &str) -> CompactRequest {
    let mut request = CompactRequest::new(session_id);
    request.model = Some(model.to_owned());
    request
}

/// A model no data layer knows: it resolves to the provider's conservative default window.
const UNKNOWN_MODEL: &str = "deepseek-tiny";

#[tokio::test]
async fn the_status_offers_the_default_beside_the_operators_models() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let status = assistant.status().await.unwrap();
    assert!(status.enabled);
    assert_eq!(
        status.default_model.as_deref(),
        Some("deepseek/deepseek-v4-pro")
    );
    assert_eq!(status.models.len(), 1, "nothing offered: the default alone");
    assert_eq!(
        status.models[0].label, "deepseek-v4-pro",
        "an unlabelled default reads as its model id"
    );

    assistant
        .providers()
        .unwrap()
        .offer(vec![offer(UNKNOWN_MODEL, "Tiny")])
        .await
        .unwrap();
    let status = assistant.status().await.unwrap();
    let listed: Vec<(&str, &str)> = status
        .models
        .iter()
        .map(|choice| (choice.id.as_str(), choice.label.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("deepseek/deepseek-v4-pro", "deepseek-v4-pro"),
            ("deepseek/deepseek-tiny", "Tiny"),
        ],
        "a default the operator did not list comes first"
    );
    assert_eq!(
        status.models[1].context_window,
        ProviderKind::Deepseek.profile().default_context_window,
        "each model resolves its own profile"
    );

    assistant
        .providers()
        .unwrap()
        .offer(vec![
            offer(UNKNOWN_MODEL, "Tiny"),
            offer("deepseek-v4-pro", "Deep"),
        ])
        .await
        .unwrap();
    let status = assistant.status().await.unwrap();
    let labels: Vec<&str> = status
        .models
        .iter()
        .map(|choice| choice.label.as_str())
        .collect();
    assert_eq!(
        labels,
        ["Tiny", "Deep"],
        "a listed default takes its place and its label"
    );
    assert_eq!(
        status.default_model.as_deref(),
        Some("deepseek/deepseek-v4-pro")
    );

    assistant
        .providers()
        .unwrap()
        .set_state(Some(false), None)
        .await
        .unwrap();
    let status = assistant.status().await.unwrap();
    assert!(!status.enabled);
    assert!(status.models.is_empty(), "switched off: nothing to choose");
    assert_eq!(status.default_model, None);
}

#[tokio::test]
async fn a_turn_runs_on_the_model_it_names_and_the_session_remembers_it() {
    let (provider, config) = start_mock(vec![reply("Tiny."), reply("Default.")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    assistant
        .providers()
        .unwrap()
        .offer(vec![offer(UNKNOWN_MODEL, "Tiny")])
        .await
        .unwrap();

    let first = converse(&assistant, choosing(say("hi"), "deepseek/deepseek-tiny")).await;
    assert_eq!(finish_of(&first), FinishReason::Stop);
    let session_id = session_of(&first);
    assert_eq!(
        provider.requests().await[0]["model"],
        UNKNOWN_MODEL,
        "the turn ran on the model it named"
    );
    let view = assistant.session(&alice(), &session_id, 0).await.unwrap();
    assert_eq!(view.model.as_deref(), Some("deepseek/deepseek-tiny"));
    assert_eq!(
        view.context.window,
        Some(ProviderKind::Deepseek.profile().default_context_window),
        "the gauge measures against the model the session continues on"
    );
    assert!(
        deployment
            .usage
            .records()
            .iter()
            .all(|record| record.model == UNKNOWN_MODEL),
        "usage is recorded against the model that ran"
    );

    // A turn naming no model runs on the default, and the session follows it.
    converse(&assistant, say_in(&session_id, "again")).await;
    assert_eq!(provider.requests().await[1]["model"], "deepseek-v4-pro");
    let view = assistant.session(&alice(), &session_id, 0).await.unwrap();
    assert_eq!(view.model.as_deref(), Some("deepseek/deepseek-v4-pro"));
    assert_eq!(view.context.window, Some(1_000_000));
}

#[tokio::test]
async fn a_model_nobody_offers_is_refused_before_the_turn_exists() {
    let (provider, config) = start_mock(vec![reply("never")]).await;
    let assistant = Deployment::default().replica(&config);
    assert!(matches!(
        assistant
            .start_turn(&alice(), choosing(say("hi"), "deepseek/deepseek-v4-flash"))
            .await,
        Err(TurnRefusal::ModelUnavailable(id)) if id == "deepseek/deepseek-v4-flash"
    ));
    // Withdrawn after a client read the status: refused the same way.
    assistant
        .providers()
        .unwrap()
        .offer(vec![offer("deepseek-v4-flash", "Fast")])
        .await
        .unwrap();
    assistant
        .providers()
        .unwrap()
        .offer(Vec::new())
        .await
        .unwrap();
    assert!(matches!(
        assistant
            .start_turn(
                &alice(),
                choosing(say_in("s1", "hi"), "deepseek/deepseek-v4-flash")
            )
            .await,
        Err(TurnRefusal::ModelUnavailable(_))
    ));
    assert_eq!(provider.calls(), 0, "nothing reached the provider");
    assert!(
        matches!(
            assistant.session(&alice(), "s1", 0).await,
            Err(SessionError::NotFound)
        ),
        "nothing was recorded"
    );
}

#[tokio::test]
async fn a_manual_compaction_folds_for_the_model_it_names() {
    let long = "x".repeat(20_000);
    let mut responses: Vec<ScriptedResponse> = (0..4).map(|_| reply(&long)).collect();
    responses.push(completion("They wrote four long notes."));
    let (provider, config) = start_mock(responses).await;
    let assistant = Deployment::default().replica(&config);
    assistant
        .providers()
        .unwrap()
        .offer(vec![offer(UNKNOWN_MODEL, "Tiny")])
        .await
        .unwrap();
    let mut session_id: Option<String> = None;
    for _ in 0..4 {
        let request = match &session_id {
            Some(id) => say_in(id, &long),
            None => say(&long),
        };
        session_id = Some(session_of(&converse(&assistant, request).await));
    }
    let session_id = session_id.unwrap();
    assert!(matches!(
        assistant
            .compact(&alice(), folding(&session_id, "deepseek/nowhere"))
            .await,
        Err(CompactError::ModelUnavailable(_))
    ));
    let compaction = assistant
        .compact(&alice(), folding(&session_id, "deepseek/deepseek-tiny"))
        .await
        .unwrap();
    assert!(compaction.compacted);
    assert_eq!(
        compaction.context.window,
        Some(ProviderKind::Deepseek.profile().default_context_window),
        "the fold is sized for the model it names"
    );
    assert_eq!(
        provider.requests().await.last().unwrap()["model"],
        UNKNOWN_MODEL,
        "and that model writes the memo"
    );
}

#[tokio::test]
async fn an_offer_names_usable_providers_once() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let refused = async |drafts: Vec<OfferDraft>| {
        matches!(
            assistant.providers().unwrap().offer(drafts).await,
            Err(ProviderError::Invalid(_))
        )
    };
    assert!(
        refused(vec![OfferDraft::new("anthropic", "claude-fable-5-1")]).await,
        "a provider with no configuration"
    );
    assert!(
        refused(vec![offer("  ", "Blank")]).await,
        "a blank model id"
    );
    assert!(
        refused(vec![
            offer("deepseek-v4-flash", "A"),
            offer("deepseek-v4-flash", "B")
        ])
        .await,
        "a model offered twice"
    );
    assistant
        .providers()
        .unwrap()
        .save("openai", {
            let mut draft = ProviderDraft::new(ProviderKind::Openai);
            draft.api_key = Some(ApiKey::default());
            draft
        })
        .await
        .unwrap();
    assert!(
        refused(vec![OfferDraft::new("openai", "gpt-5.6")]).await,
        "a provider that has no key"
    );
    let saved = assistant
        .providers()
        .unwrap()
        .offer(vec![offer(" deepseek-v4-flash ", "  ")])
        .await
        .unwrap();
    assert_eq!(saved.probe_error, None, "DeepSeek reports nothing to probe");
    let offered = &saved.overview.offered[0];
    assert_eq!(offered.id, "deepseek/deepseek-v4-flash");
    assert_eq!(
        offered.label, "deepseek-v4-flash",
        "a blank label is the model id"
    );
}
