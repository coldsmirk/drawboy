-- A provider is what an operator set up, by an id of its own; its kind is what it speaks. A provider
-- kept so far takes its kind for its id: so the active one, the models offered on it, and every
-- conversation's origin go on naming it.
ALTER TABLE drawboy_providers RENAME COLUMN provider TO id;
ALTER TABLE drawboy_providers ADD COLUMN kind TEXT;
UPDATE drawboy_providers SET kind = id;
ALTER TABLE drawboy_providers ALTER COLUMN kind SET NOT NULL;
-- What people read for the provider; empty is its kind's.
ALTER TABLE drawboy_providers ADD COLUMN label TEXT NOT NULL DEFAULT '';
