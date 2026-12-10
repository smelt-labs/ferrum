-- Ferrum Initial PostgreSQL Schema
-- Extensions (standard in postgres:16-alpine)
CREATE EXTENSION IF NOT EXISTS pgcrypto;
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- ============================================================================
-- 1. Accounts & Per-Account Display ID Sequences
-- ============================================================================
CREATE TABLE accounts (
    id SERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    locale INTEGER NOT NULL DEFAULT 0,
    domain VARCHAR(100),
    support_email VARCHAR(100),
    feature_flags BIGINT NOT NULL DEFAULT 0,
    feature_flags_ext_1 BIGINT NOT NULL DEFAULT 0,
    auto_resolve_duration INTEGER,
    limits JSONB NOT NULL DEFAULT '{}'::jsonb,
    custom_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    internal_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    settings JSONB NOT NULL DEFAULT '{}'::jsonb,
    status INTEGER NOT NULL DEFAULT 0, -- 0: active, 1: suspended
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE OR REPLACE FUNCTION accounts_after_insert_row_fn()
RETURNS TRIGGER AS $$
BEGIN
    EXECUTE format('CREATE SEQUENCE IF NOT EXISTS conv_dpid_seq_%s START WITH 1 INCREMENT BY 1', NEW.id);
    EXECUTE format('CREATE SEQUENCE IF NOT EXISTS camp_dpid_seq_%s START WITH 1 INCREMENT BY 1', NEW.id);
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER accounts_after_insert_row_tr
    AFTER INSERT ON accounts
    FOR EACH ROW
    EXECUTE FUNCTION accounts_after_insert_row_fn();

-- ============================================================================
-- 2. Users, Account Users & Access Tokens
-- ============================================================================
CREATE TABLE users (
    id SERIAL PRIMARY KEY,
    provider VARCHAR(100) NOT NULL DEFAULT 'email',
    uid VARCHAR(255) NOT NULL DEFAULT '',
    encrypted_password VARCHAR(255) NOT NULL DEFAULT '',
    name VARCHAR(255) NOT NULL,
    display_name VARCHAR(255),
    email VARCHAR(255) NOT NULL,
    tokens JSONB NOT NULL DEFAULT '{}'::jsonb,
    pubsub_token VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(24), 'hex'),
    availability INTEGER NOT NULL DEFAULT 0, -- 0: online, 1: offline, 2: busy
    ui_settings JSONB NOT NULL DEFAULT '{}'::jsonb,
    custom_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    type VARCHAR(100), -- STI e.g. 'SuperAdmin'
    message_signature TEXT,
    confirmed_at TIMESTAMPTZ,
    otp_secret VARCHAR(255),
    otp_required_for_login BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX idx_users_uid_provider ON users (uid, provider);
CREATE UNIQUE INDEX idx_users_email_lower ON users (LOWER(email));

CREATE TABLE account_users (
    id BIGSERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role INTEGER NOT NULL DEFAULT 0, -- 0: agent, 1: administrator
    inviter_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    active_at TIMESTAMPTZ,
    availability INTEGER NOT NULL DEFAULT 0, -- 0: online, 1: offline, 2: busy
    auto_offline BOOLEAN NOT NULL DEFAULT TRUE,
    custom_role_id INTEGER,
    agent_capacity_policy_id INTEGER,
    accepts_conversations BOOLEAN NOT NULL DEFAULT TRUE,
    accepts_calls BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (account_id, user_id)
);

CREATE INDEX idx_account_users_user_id ON account_users (user_id);

CREATE TABLE access_tokens (
    id BIGSERIAL PRIMARY KEY,
    owner_type VARCHAR(100) NOT NULL, -- 'User' | 'AgentBot' | 'PlatformApp'
    owner_id BIGINT NOT NULL,
    token VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(24), 'hex'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_access_tokens_owner ON access_tokens (owner_type, owner_id);

-- ============================================================================
-- 3. Help Center Portals, Categories & Articles (referenced by inboxes)
-- ============================================================================
CREATE TABLE portals (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    slug VARCHAR(255) NOT NULL UNIQUE,
    custom_domain VARCHAR(255),
    color VARCHAR(32) DEFAULT '#1f93ff',
    homepage_link VARCHAR(512),
    page_title VARCHAR(255),
    header_text TEXT,
    archived BOOLEAN NOT NULL DEFAULT FALSE,
    config JSONB NOT NULL DEFAULT '{"allowed_locales":["en"],"default_locale":"en"}'::jsonb,
    ssl_settings JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_portals_account_id ON portals (account_id);

CREATE TABLE categories (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    portal_id INTEGER NOT NULL REFERENCES portals(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    slug VARCHAR(255) NOT NULL,
    description TEXT,
    locale VARCHAR(32) NOT NULL DEFAULT 'en',
    position INTEGER NOT NULL DEFAULT 0,
    icon VARCHAR(64),
    parent_category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    associated_category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (slug, locale, portal_id)
);

CREATE TABLE folders (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE articles (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    portal_id INTEGER NOT NULL REFERENCES portals(id) ON DELETE CASCADE,
    category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    folder_id INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    author_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    associated_article_id INTEGER REFERENCES articles(id) ON DELETE SET NULL,
    title VARCHAR(512) NOT NULL,
    slug VARCHAR(512) NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    description TEXT,
    status INTEGER NOT NULL DEFAULT 0, -- 0: draft, 1: published, 2: archived
    views INTEGER NOT NULL DEFAULT 0,
    locale VARCHAR(32) NOT NULL DEFAULT 'en',
    position INTEGER NOT NULL DEFAULT 0,
    meta JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (slug, portal_id)
);

CREATE TABLE portals_members (
    portal_id INTEGER NOT NULL REFERENCES portals(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (portal_id, user_id)
);

CREATE TABLE related_categories (
    category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    related_category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    PRIMARY KEY (category_id, related_category_id)
);

-- ============================================================================
-- 4. Inboxes, Channels, Inbox Members & Working Hours
-- ============================================================================
CREATE TABLE inboxes (
    id SERIAL PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    channel_type VARCHAR(100) NOT NULL, -- 'Channel::WebWidget' | 'Channel::Api'
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    enable_auto_assignment BOOLEAN NOT NULL DEFAULT TRUE,
    greeting_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    greeting_message TEXT,
    email_address VARCHAR(255),
    working_hours_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    out_of_office_message TEXT,
    timezone VARCHAR(100) NOT NULL DEFAULT 'UTC',
    enable_email_collect BOOLEAN NOT NULL DEFAULT TRUE,
    csat_survey_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    allow_messages_after_resolved BOOLEAN NOT NULL DEFAULT TRUE,
    auto_assignment_config JSONB NOT NULL DEFAULT '{}'::jsonb,
    lock_to_single_conversation BOOLEAN NOT NULL DEFAULT FALSE,
    portal_id INTEGER REFERENCES portals(id) ON DELETE SET NULL,
    sender_name_type INTEGER NOT NULL DEFAULT 0, -- 0: friendly, 1: professional
    business_name VARCHAR(255),
    csat_config JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_inboxes_account_id ON inboxes (account_id);
CREATE INDEX idx_inboxes_channel ON inboxes (channel_id, channel_type);
CREATE INDEX idx_inboxes_portal_id ON inboxes (portal_id);

CREATE TABLE channel_web_widgets (
    id SERIAL PRIMARY KEY,
    website_url VARCHAR(512),
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    website_token VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(16), 'hex'),
    widget_color VARCHAR(32) NOT NULL DEFAULT '#1f93ff',
    welcome_title VARCHAR(255),
    welcome_tagline VARCHAR(512),
    feature_flags INTEGER NOT NULL DEFAULT 7,
    reply_time INTEGER NOT NULL DEFAULT 0, -- 0: in_a_few_minutes, 1: in_a_few_hours, 2: in_a_day
    hmac_token VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(24), 'hex'),
    pre_chat_form_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    pre_chat_form_options JSONB NOT NULL DEFAULT '{}'::jsonb,
    hmac_mandatory BOOLEAN NOT NULL DEFAULT FALSE,
    continuity_via_email BOOLEAN NOT NULL DEFAULT TRUE,
    allowed_domains TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE channel_api (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    webhook_url VARCHAR(512),
    identifier VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(16), 'hex'),
    hmac_token VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(24), 'hex'),
    hmac_mandatory BOOLEAN NOT NULL DEFAULT FALSE,
    additional_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    secret VARCHAR(255),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE inbox_members (
    id SERIAL PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    inbox_id INTEGER NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (inbox_id, user_id)
);

CREATE TABLE working_hours (
    id BIGSERIAL PRIMARY KEY,
    inbox_id INTEGER REFERENCES inboxes(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    day_of_week INTEGER NOT NULL, -- 0..6
    closed_all_day BOOLEAN NOT NULL DEFAULT FALSE,
    open_all_day BOOLEAN NOT NULL DEFAULT FALSE,
    open_hour INTEGER,
    open_minutes INTEGER,
    close_hour INTEGER,
    close_minutes INTEGER,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_working_hours_inbox_id ON working_hours (inbox_id);

-- ============================================================================
-- 5. Contacts, Contact Inboxes & Notes
-- ============================================================================
CREATE TABLE contacts (
    id SERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL DEFAULT '',
    middle_name VARCHAR(255),
    last_name VARCHAR(255),
    email VARCHAR(255),
    phone_number VARCHAR(64),
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    additional_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    custom_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    verified_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    identifier VARCHAR(255),
    last_activity_at TIMESTAMPTZ,
    contact_type INTEGER NOT NULL DEFAULT 0, -- 0: visitor, 1: lead, 2: customer
    location VARCHAR(255),
    country_code VARCHAR(16),
    blocked BOOLEAN NOT NULL DEFAULT FALSE,
    company_id INTEGER,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX uniq_email_per_account_contact
    ON contacts (LOWER(email), account_id)
    WHERE email IS NOT NULL AND email <> '';
CREATE UNIQUE INDEX uniq_identifier_per_account_contact
    ON contacts (identifier, account_id)
    WHERE identifier IS NOT NULL AND identifier <> '';
CREATE INDEX idx_contacts_account_last_activity ON contacts (account_id, last_activity_at DESC NULLS LAST);
CREATE INDEX idx_contacts_name_trgm ON contacts USING gin (name gin_trgm_ops);
CREATE INDEX idx_contacts_email_trgm ON contacts USING gin (email gin_trgm_ops);
CREATE INDEX idx_contacts_phone_trgm ON contacts USING gin (phone_number gin_trgm_ops);
CREATE INDEX idx_contacts_identifier_trgm ON contacts USING gin (identifier gin_trgm_ops);

CREATE TABLE contact_inboxes (
    id BIGSERIAL PRIMARY KEY,
    contact_id INTEGER NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    inbox_id INTEGER NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    hmac_verified BOOLEAN NOT NULL DEFAULT FALSE,
    pubsub_token VARCHAR(255) NOT NULL UNIQUE DEFAULT encode(gen_random_bytes(24), 'hex'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (inbox_id, source_id)
);

CREATE INDEX idx_contact_inboxes_contact_inbox ON contact_inboxes (contact_id, inbox_id);

CREATE TABLE notes (
    id SERIAL PRIMARY KEY,
    content TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    contact_id INTEGER NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    user_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- ============================================================================
-- 6. Teams, Labels, Taggings & Canned Responses
-- ============================================================================
CREATE TABLE teams (
    id SERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    description TEXT,
    allow_auto_assign BOOLEAN NOT NULL DEFAULT TRUE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    icon VARCHAR(64),
    icon_color VARCHAR(32),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (name, account_id)
);

CREATE TABLE team_members (
    id SERIAL PRIMARY KEY,
    team_id INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (team_id, user_id)
);

CREATE TABLE labels (
    id SERIAL PRIMARY KEY,
    title VARCHAR(255) NOT NULL,
    description TEXT,
    color VARCHAR(32) NOT NULL DEFAULT '#1f93ff',
    show_on_sidebar BOOLEAN NOT NULL DEFAULT TRUE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (title, account_id)
);

CREATE TABLE tags (
    id SERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL UNIQUE,
    taggings_count INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE taggings (
    id SERIAL PRIMARY KEY,
    tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    taggable_type VARCHAR(100) NOT NULL,
    taggable_id BIGINT NOT NULL,
    tagger_type VARCHAR(100),
    tagger_id BIGINT,
    context VARCHAR(128) NOT NULL DEFAULT 'labels',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_taggings_lookup ON taggings (taggable_type, taggable_id, context);
CREATE UNIQUE INDEX uniq_taggings_tag_target ON taggings (tag_id, taggable_type, taggable_id, context);

CREATE TABLE canned_responses (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    short_code VARCHAR(255) NOT NULL,
    content TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (account_id, short_code)
);

-- ============================================================================
-- 7. Agent Bots (referenced by conversations)
-- ============================================================================
CREATE TABLE agent_bots (
    id SERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    description TEXT,
    outgoing_url VARCHAR(512),
    account_id INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
    bot_type INTEGER NOT NULL DEFAULT 0, -- 0: webhook
    bot_config JSONB NOT NULL DEFAULT '{}'::jsonb,
    secret VARCHAR(255),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE agent_bot_inboxes (
    id SERIAL PRIMARY KEY,
    inbox_id INTEGER NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    agent_bot_id INTEGER NOT NULL REFERENCES agent_bots(id) ON DELETE CASCADE,
    status INTEGER NOT NULL DEFAULT 0, -- 0: active, 1: inactive
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (inbox_id, agent_bot_id)
);

-- ============================================================================
-- 8. Conversations, Messages & Attachments
-- ============================================================================
CREATE TABLE conversations (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    inbox_id INTEGER NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    status INTEGER NOT NULL DEFAULT 0, -- 0: open, 1: resolved, 2: pending, 3: snoozed
    assignee_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    contact_id INTEGER REFERENCES contacts(id) ON DELETE CASCADE,
    display_id INTEGER NOT NULL,
    contact_last_seen_at TIMESTAMPTZ,
    agent_last_seen_at TIMESTAMPTZ,
    assignee_last_seen_at TIMESTAMPTZ,
    additional_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    custom_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    contact_inbox_id BIGINT REFERENCES contact_inboxes(id) ON DELETE SET NULL,
    uuid UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    identifier VARCHAR(255),
    last_activity_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_message_at TIMESTAMPTZ,
    status_changed_at TIMESTAMPTZ,
    team_id INTEGER REFERENCES teams(id) ON DELETE SET NULL,
    campaign_id INTEGER,
    snoozed_until TIMESTAMPTZ,
    first_reply_created_at TIMESTAMPTZ,
    priority INTEGER, -- 0: low, 1: medium, 2: high, 3: urgent
    sla_policy_id INTEGER,
    waiting_since TIMESTAMPTZ,
    cached_label_list TEXT,
    muted BOOLEAN NOT NULL DEFAULT FALSE,
    assignee_agent_bot_id INTEGER REFERENCES agent_bots(id) ON DELETE SET NULL,
    ai_assignee_type VARCHAR(100),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (account_id, display_id)
);

CREATE INDEX idx_conversations_filter ON conversations (account_id, inbox_id, status, assignee_id);
CREATE INDEX idx_conversations_last_msg ON conversations (account_id, last_message_at DESC NULLS LAST, display_id DESC);
CREATE INDEX idx_conversations_status_account ON conversations (status, account_id);

CREATE OR REPLACE FUNCTION conversations_before_insert_row_fn()
RETURNS TRIGGER AS $$
BEGIN
    IF NEW.display_id IS NULL OR NEW.display_id = 0 THEN
        NEW.display_id := nextval('conv_dpid_seq_' || NEW.account_id);
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER conversations_before_insert_row_tr
    BEFORE INSERT ON conversations
    FOR EACH ROW
    EXECUTE FUNCTION conversations_before_insert_row_fn();

CREATE TABLE messages (
    id SERIAL PRIMARY KEY,
    content TEXT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    inbox_id INTEGER NOT NULL REFERENCES inboxes(id) ON DELETE CASCADE,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    message_type INTEGER NOT NULL DEFAULT 0, -- 0: incoming, 1: outgoing, 2: activity, 3: template
    private BOOLEAN NOT NULL DEFAULT FALSE,
    status INTEGER NOT NULL DEFAULT 0, -- 0: sent, 1: delivered, 2: read, 3: failed
    source_id TEXT,
    content_type INTEGER NOT NULL DEFAULT 0, -- 0: text .. 12: voice_call
    content_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    sender_type VARCHAR(100), -- 'User' | 'Contact' | 'AgentBot'
    sender_id BIGINT,
    external_source_ids JSONB NOT NULL DEFAULT '{}'::jsonb,
    additional_attributes JSONB NOT NULL DEFAULT '{}'::jsonb,
    processed_message_content TEXT,
    sentiment JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_messages_conversation ON messages (conversation_id, account_id, created_at DESC);
CREATE INDEX idx_messages_sender ON messages (sender_type, sender_id);
CREATE INDEX idx_messages_content_trgm ON messages USING gin (content gin_trgm_ops);

CREATE TABLE attachments (
    id SERIAL PRIMARY KEY,
    file_type INTEGER NOT NULL DEFAULT 0, -- 0: image .. 12: embed
    external_url VARCHAR(1024),
    coordinates_lat DOUBLE PRECISION,
    coordinates_long DOUBLE PRECISION,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    fallback_title VARCHAR(255),
    extension VARCHAR(32),
    file_name VARCHAR(255),
    content_type VARCHAR(255),
    byte_size BIGINT,
    storage_key VARCHAR(512),
    meta JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_attachments_message_id ON attachments (message_id);

-- ============================================================================
-- 9. Phase 2+ Tables: Webhooks, Automation, Macros, Custom Attrs, Reports, Notifications
-- ============================================================================
CREATE TABLE webhooks (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    inbox_id INTEGER REFERENCES inboxes(id) ON DELETE CASCADE,
    url VARCHAR(512) NOT NULL,
    webhook_type INTEGER NOT NULL DEFAULT 0, -- 0: account_type, 1: inbox_type
    subscriptions JSONB NOT NULL DEFAULT '[]'::jsonb,
    name VARCHAR(255),
    secret VARCHAR(255),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (account_id, url)
);

CREATE TABLE automation_rules (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    description TEXT,
    event_name VARCHAR(100) NOT NULL,
    conditions JSONB NOT NULL DEFAULT '[]'::jsonb,
    actions JSONB NOT NULL DEFAULT '[]'::jsonb,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    execution_delay INTEGER,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE automation_rule_pending_executions (
    id BIGSERIAL PRIMARY KEY,
    automation_rule_id INTEGER NOT NULL REFERENCES automation_rules(id) ON DELETE CASCADE,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    execute_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE macros (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    visibility INTEGER NOT NULL DEFAULT 0, -- 0: personal, 1: global
    created_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    updated_by_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    actions JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE custom_attribute_definitions (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    attribute_display_name VARCHAR(255) NOT NULL,
    attribute_key VARCHAR(255) NOT NULL,
    attribute_display_type INTEGER NOT NULL DEFAULT 0, -- 0..7
    attribute_model INTEGER NOT NULL DEFAULT 0, -- 0: conversation, 1: contact, 2: company
    default_value VARCHAR(255),
    attribute_values JSONB NOT NULL DEFAULT '[]'::jsonb,
    attribute_description TEXT,
    regex_pattern VARCHAR(255),
    regex_cue VARCHAR(255),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (attribute_key, attribute_model, account_id)
);

CREATE TABLE reporting_events (
    id BIGSERIAL PRIMARY KEY,
    name VARCHAR(100) NOT NULL,
    value DOUBLE PRECISION NOT NULL DEFAULT 0,
    value_in_business_hours DOUBLE PRECISION,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    inbox_id INTEGER REFERENCES inboxes(id) ON DELETE SET NULL,
    user_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE,
    event_start_time TIMESTAMPTZ,
    event_end_time TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_reporting_events_account_name_created ON reporting_events (account_id, name, created_at);

CREATE TABLE reporting_events_rollups (
    id BIGSERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    date DATE NOT NULL,
    dimension_type VARCHAR(64) NOT NULL,
    dimension_id INTEGER NOT NULL,
    metric VARCHAR(64) NOT NULL,
    count BIGINT NOT NULL DEFAULT 0,
    sum_value DOUBLE PRECISION NOT NULL DEFAULT 0,
    sum_value_business_hours DOUBLE PRECISION NOT NULL DEFAULT 0,
    UNIQUE (account_id, date, dimension_type, dimension_id, metric)
);

CREATE TABLE notifications (
    id BIGSERIAL PRIMARY KEY,
    notification_type INTEGER NOT NULL,
    primary_actor_type VARCHAR(100) NOT NULL,
    primary_actor_id BIGINT NOT NULL,
    secondary_actor_type VARCHAR(100),
    secondary_actor_id BIGINT,
    read_at TIMESTAMPTZ,
    snoozed_until TIMESTAMPTZ,
    last_activity_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    meta JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_notifications_user_account ON notifications (user_id, account_id, created_at DESC);

CREATE TABLE notification_settings (
    id SERIAL PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    email_flags INTEGER NOT NULL DEFAULT 0,
    push_flags INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (account_id, user_id)
);
