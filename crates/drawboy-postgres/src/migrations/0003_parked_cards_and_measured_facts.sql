-- The card a running turn waits on, written before the card is announced: an answer landing on
-- any replica is checked against it. A claim, a commit, and a release clear it.
ALTER TABLE drawboy_sessions
    ADD COLUMN parked_id   TEXT,
    ADD COLUMN parked_kind TEXT;

-- The provider endpoint an offered model's facts were measured at: facts from another endpoint
-- describe another deployment of the model. The facts stored so far were measured at their
-- provider's endpoint of the time — taken to be its current one.
ALTER TABLE drawboy_offered_models ADD COLUMN measured_at TEXT NOT NULL DEFAULT '';
UPDATE drawboy_offered_models AS offered
    SET measured_at = providers.base_url
    FROM drawboy_providers AS providers
    WHERE providers.provider = offered.provider;
