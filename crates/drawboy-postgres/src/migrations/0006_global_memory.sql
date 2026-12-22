-- The scope every conversation reads is `global`; it was `platform`.
ALTER TABLE drawboy_memories
    DROP CONSTRAINT drawboy_memories_scope_agrees,
    DROP CONSTRAINT drawboy_memories_scope_check;
UPDATE drawboy_memories SET scope = 'global' WHERE scope = 'platform';
ALTER TABLE drawboy_memories
    ADD CONSTRAINT drawboy_memories_scope_check CHECK (scope IN ('global', 'scoped')),
    ADD CONSTRAINT drawboy_memories_scope_agrees CHECK (
        (scope = 'global' AND scope_key IS NULL) OR (scope = 'scoped' AND scope_key IS NOT NULL)
    );

-- And the policy's cap of it.
UPDATE drawboy_settings
    SET value = ((value::jsonb - 'platform_cap')
                 || jsonb_build_object('global_cap', value -> 'platform_cap'))::json
    WHERE key = 'memory_policy' AND value::jsonb ? 'platform_cap';
