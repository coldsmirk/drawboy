-- The models the operator offers users besides the default, in the operator's order. Each rides
-- a stored provider configuration (its endpoint, key, and settings) and goes with it. `facts`
-- holds what the provider reported about the model when the list was saved.
CREATE TABLE drawboy_offered_models (
    provider TEXT NOT NULL REFERENCES drawboy_providers (provider) ON DELETE CASCADE,
    model    TEXT NOT NULL,
    label    TEXT NOT NULL,
    facts    JSON NOT NULL DEFAULT '{}',
    position INTEGER NOT NULL UNIQUE,
    PRIMARY KEY (provider, model)
);
