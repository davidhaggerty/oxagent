-- v57 → v58: outbound thinking control on providers.
--
-- `reasoning_effort` (the stored level) and `thinking_style` (the explicit
-- wire-style pin) land on both provider tables: connection rows carry the
-- per-endpoint default their profiles inherit, profile rows carry the
-- per-model override. NULL on both columns means "nothing emitted" — existing
-- rows keep their byte-identical request bodies. Style strings are validated
-- against the resolver's catalog by CHECK constraints; enum-level validation
-- of the effort column matches shared::ReasoningEffort.

ALTER TABLE provider_connections
    ADD COLUMN reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high'));

ALTER TABLE provider_connections
    ADD COLUMN thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'qwen_toggle', 'deepseek_model', 'openrouter_effort',
         'effort', 'messages_budget', 'none'));

ALTER TABLE provider_profiles
    ADD COLUMN reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high'));

ALTER TABLE provider_profiles
    ADD COLUMN thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'qwen_toggle', 'deepseek_model', 'openrouter_effort',
         'effort', 'messages_budget', 'none'));
