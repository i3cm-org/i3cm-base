--
-- PostgreSQL database dump
--


-- Dumped from database version 19.0
-- Dumped by pg_dump version 19.0

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: pg_trgm; Type: EXTENSION; Schema: -; Owner: -
--

CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;


--
-- Name: EXTENSION pg_trgm; Type: COMMENT; Schema: -; Owner: -
--

COMMENT ON EXTENSION pg_trgm IS 'text similarity measurement and index searching based on trigrams';


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: assignment; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.assignment (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    profile text NOT NULL,
    carrier uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint
);


--
-- Name: blob; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.blob (
    sha256 text NOT NULL,
    data bytea NOT NULL,
    stored_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: content; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.content (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    sha256 text NOT NULL,
    media_type text NOT NULL,
    size bigint NOT NULL,
    filename text,
    valid_from bigint NOT NULL,
    valid_to bigint
);


--
-- Name: drone_error; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.drone_error (
    tenant_id uuid NOT NULL,
    account uuid NOT NULL,
    at timestamp with time zone DEFAULT now() NOT NULL,
    error_id text NOT NULL,
    description text NOT NULL
);


--
-- Name: filter_event; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.filter_event (
    seq bigint NOT NULL,
    tenant_id uuid NOT NULL,
    filter text NOT NULL,
    object_id uuid NOT NULL,
    kind text NOT NULL,
    type_name text NOT NULL,
    room_id uuid,
    at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: filter_event_gone; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.filter_event_gone (
    tenant_id uuid NOT NULL,
    filter text NOT NULL,
    upto bigint NOT NULL
);


--
-- Name: filter_event_pruned; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.filter_event_pruned (
    tenant_id uuid NOT NULL,
    upto bigint NOT NULL
);


--
-- Name: filter_event_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.filter_event_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: generator; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.generator (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    origin text NOT NULL,
    module text,
    name text,
    identity uuid NOT NULL,
    owner uuid,
    rrule text NOT NULL,
    target jsonb NOT NULL,
    rules jsonb DEFAULT '{}'::jsonb NOT NULL,
    state text DEFAULT 'active'::text NOT NULL,
    failures integer DEFAULT 0 NOT NULL,
    runs bigint DEFAULT 0 NOT NULL,
    since timestamp with time zone DEFAULT now() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: generator_notice; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.generator_notice (
    tenant_id uuid NOT NULL,
    generator_id uuid NOT NULL,
    error jsonb NOT NULL,
    count integer NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: generator_run; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.generator_run (
    tenant_id uuid NOT NULL,
    generator_id uuid NOT NULL,
    due timestamp with time zone NOT NULL,
    done_at timestamp with time zone,
    worker text,
    result text,
    error jsonb,
    created jsonb
);


--
-- Name: generator_template; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.generator_template (
    tenant_id uuid NOT NULL,
    generator_id uuid NOT NULL,
    id uuid NOT NULL,
    ord integer NOT NULL,
    data jsonb NOT NULL
);


--
-- Name: idempotency; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.idempotency (
    tenant_id uuid NOT NULL,
    account uuid NOT NULL,
    key text NOT NULL,
    scope text NOT NULL,
    body_sha text NOT NULL,
    state text NOT NULL,
    status integer,
    response jsonb,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: instance_secret; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.instance_secret (
    name text NOT NULL,
    value bytea NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: invitation; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.invitation (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    tenant_id uuid NOT NULL,
    account uuid NOT NULL,
    hash text NOT NULL,
    created_by uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    used_at timestamp with time zone,
    revoked_at timestamp with time zone,
    device uuid,
    device_expires_at timestamp with time zone
);


--
-- Name: lease; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.lease (
    tenant_id uuid NOT NULL,
    id text NOT NULL,
    object_id uuid NOT NULL,
    mode text NOT NULL,
    holder uuid NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    scope text DEFAULT 'all'::text NOT NULL,
    wopi_lock_id text,
    part boolean DEFAULT false NOT NULL
);


--
-- Name: lease_break; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.lease_break (
    tenant_id uuid NOT NULL,
    lease text NOT NULL,
    broken_by uuid NOT NULL,
    holder uuid NOT NULL,
    at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: module_active; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_active (
    tenant_id uuid NOT NULL,
    name text NOT NULL,
    activated_at timestamp with time zone DEFAULT now() NOT NULL,
    txn bigint
);


--
-- Name: module_carrier; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_carrier (
    tenant_id uuid NOT NULL,
    module text NOT NULL,
    name text NOT NULL,
    account uuid NOT NULL
);


--
-- Name: module_held; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_held (
    tenant_id uuid NOT NULL,
    catalog text NOT NULL,
    module text NOT NULL,
    error_id text NOT NULL,
    held_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: module_install; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_install (
    name text NOT NULL,
    version text NOT NULL,
    sha256 text NOT NULL,
    installed_at timestamp with time zone DEFAULT now() NOT NULL,
    catalog jsonb NOT NULL
);


--
-- Name: module_install_history; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_install_history (
    name text NOT NULL,
    version text NOT NULL,
    sha256 text NOT NULL,
    installed_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: module_room; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_room (
    tenant_id uuid NOT NULL,
    name text NOT NULL,
    room_id uuid NOT NULL
);


--
-- Name: module_version; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.module_version (
    tenant_id uuid NOT NULL,
    name text NOT NULL,
    version text
);


--
-- Name: object; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.object (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    created_txn bigint NOT NULL,
    last_txn bigint
);


--
-- Name: object_change; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.object_change (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    txn bigint NOT NULL
);


--
-- Name: object_state; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.object_state (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    room_id uuid NOT NULL,
    deleted_at timestamp with time zone,
    valid_from bigint NOT NULL,
    valid_to bigint
);


--
-- Name: object_type; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.object_type (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    type_name text NOT NULL,
    implied boolean NOT NULL,
    deleted_at timestamp with time zone,
    valid_from bigint NOT NULL,
    valid_to bigint
);


--
-- Name: profile; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.profile (
    tenant_id uuid NOT NULL,
    name text NOT NULL,
    guardian boolean NOT NULL
);


--
-- Name: profile_include; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.profile_include (
    tenant_id uuid NOT NULL,
    profile text NOT NULL,
    includes text NOT NULL
);


--
-- Name: profile_right; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.profile_right (
    tenant_id uuid NOT NULL,
    profile text NOT NULL,
    idx integer NOT NULL,
    sign text NOT NULL,
    arts text[] NOT NULL,
    types text[] NOT NULL,
    room_id uuid NOT NULL,
    cond text
);


--
-- Name: purge_log; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.purge_log (
    id bigint NOT NULL,
    at timestamp with time zone DEFAULT now() NOT NULL,
    tenant_id uuid NOT NULL,
    kind text NOT NULL,
    target text NOT NULL,
    who text NOT NULL,
    summary jsonb NOT NULL
);


--
-- Name: purge_log_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.purge_log_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: purge_log_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.purge_log_id_seq OWNED BY public.purge_log.id;


--
-- Name: r_base_groupmembership_group; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_base_groupmembership_group (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_base_groupmembership_group_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_base_groupmembership_group_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_base_groupmembership_group_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_base_groupmembership_group_seq_seq OWNED BY public.r_base_groupmembership_group.seq;


--
-- Name: r_base_groupmembership_member; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_base_groupmembership_member (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_base_groupmembership_member_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_base_groupmembership_member_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_base_groupmembership_member_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_base_groupmembership_member_seq_seq OWNED BY public.r_base_groupmembership_member.seq;


--
-- Name: r_base_room_parent; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_base_room_parent (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_base_room_parent_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_base_room_parent_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_base_room_parent_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_base_room_parent_seq_seq OWNED BY public.r_base_room_parent.seq;


--
-- Name: r_fibu_journalline_account; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_fibu_journalline_account (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_fibu_journalline_account_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_fibu_journalline_account_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_fibu_journalline_account_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_fibu_journalline_account_seq_seq OWNED BY public.r_fibu_journalline_account.seq;


--
-- Name: r_fibu_journalline_entry; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_fibu_journalline_entry (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_fibu_journalline_entry_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_fibu_journalline_entry_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_fibu_journalline_entry_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_fibu_journalline_entry_seq_seq OWNED BY public.r_fibu_journalline_entry.seq;


--
-- Name: r_legacy_sheet_folder; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_legacy_sheet_folder (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_legacy_sheet_folder_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_legacy_sheet_folder_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_legacy_sheet_folder_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_legacy_sheet_folder_seq_seq OWNED BY public.r_legacy_sheet_folder.seq;


--
-- Name: r_sample_mailattachment_mail; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_sample_mailattachment_mail (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_sample_mailattachment_mail_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_sample_mailattachment_mail_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_sample_mailattachment_mail_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_sample_mailattachment_mail_seq_seq OWNED BY public.r_sample_mailattachment_mail.seq;


--
-- Name: r_sample_task_assignees; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_sample_task_assignees (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_sample_task_assignees_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_sample_task_assignees_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_sample_task_assignees_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_sample_task_assignees_seq_seq OWNED BY public.r_sample_task_assignees.seq;


--
-- Name: r_sample_task_concerns; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_sample_task_concerns (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_sample_task_concerns_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_sample_task_concerns_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_sample_task_concerns_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_sample_task_concerns_seq_seq OWNED BY public.r_sample_task_concerns.seq;


--
-- Name: r_sample_task_editor; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.r_sample_task_editor (
    tenant_id uuid NOT NULL,
    id uuid NOT NULL,
    a_id uuid NOT NULL,
    b_id uuid NOT NULL,
    rank integer,
    valid_from bigint NOT NULL,
    valid_to bigint,
    seq bigint NOT NULL
);


--
-- Name: r_sample_task_editor_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.r_sample_task_editor_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: r_sample_task_editor_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.r_sample_task_editor_seq_seq OWNED BY public.r_sample_task_editor.seq;


--
-- Name: schedule_run; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.schedule_run (
    tenant_id uuid NOT NULL,
    module text NOT NULL,
    op text NOT NULL,
    due timestamp with time zone NOT NULL,
    done_at timestamp with time zone,
    worker text,
    result text
);


--
-- Name: schema_state; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.schema_state (
    hash text NOT NULL,
    applied_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: server_generation; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.server_generation
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: server_instance; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.server_instance (
    generation bigint NOT NULL,
    catalog text NOT NULL,
    host text,
    started_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: t_base_account; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_account (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    login text,
    email text,
    deactivated boolean
);


--
-- Name: t_base_agentaccount; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_agentaccount (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    purpose text
);


--
-- Name: t_base_carrier; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_carrier (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone
);


--
-- Name: t_base_company; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_company (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    name text
);


--
-- Name: t_base_droneaccount; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_droneaccount (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone
);


--
-- Name: t_base_droneconfig; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_droneconfig (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    filters text[],
    worker text,
    concurrency bigint,
    "pollSeconds" bigint
);


--
-- Name: t_base_group; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_group (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    name text
);


--
-- Name: t_base_groupmembership; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_groupmembership (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone
);


--
-- Name: t_base_person; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_person (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    "lastName" text,
    "firstName" text,
    "birthDate" date
);


--
-- Name: t_base_personaccount; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_personaccount (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone
);


--
-- Name: t_base_room; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_base_room (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    name text
);


--
-- Name: t_fibu_journalentry; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_fibu_journalentry (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    "documentDate" date,
    "postingDate" date,
    "documentNumber" text,
    text text,
    "fiscalYear" bigint
);


--
-- Name: t_fibu_journalline; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_fibu_journalline (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    side text,
    amount jsonb
);


--
-- Name: t_fibu_ledgeraccount; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_fibu_ledgeraccount (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    number text,
    name text,
    kind text
);


--
-- Name: t_legacy_folder; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_legacy_folder (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    name text
);


--
-- Name: t_legacy_sheet; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_legacy_sheet (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    title text
);


--
-- Name: t_sample_document; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_sample_document (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    title text
);


--
-- Name: t_sample_mail; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_sample_mail (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    "receivedAt" timestamp with time zone,
    sender text,
    subject text,
    recipients text[],
    "messageId" text
);


--
-- Name: t_sample_mailattachment; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_sample_mailattachment (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    filename text
);


--
-- Name: t_sample_task; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.t_sample_task (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint,
    deleted_at timestamp with time zone,
    subject text,
    description jsonb,
    due timestamp with time zone,
    status text,
    origin text
);


--
-- Name: tenant; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tenant (
    id uuid NOT NULL,
    name text NOT NULL,
    root_room uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    development boolean DEFAULT false NOT NULL,
    time_zone text
);


--
-- Name: tenant_clock; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tenant_clock (
    tenant_id uuid NOT NULL,
    seq bigint NOT NULL
);


--
-- Name: tenant_sync; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tenant_sync (
    tenant_id uuid NOT NULL,
    catalog text NOT NULL,
    complete boolean NOT NULL,
    synced_at timestamp with time zone DEFAULT now() NOT NULL,
    state text DEFAULT 'complete'::text NOT NULL,
    generation bigint
);


--
-- Name: text_part; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.text_part (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    text_type text NOT NULL,
    content text NOT NULL,
    media_type text NOT NULL,
    valid_from bigint NOT NULL,
    valid_to bigint
);


--
-- Name: token; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.token (
    hash text NOT NULL,
    tenant_id uuid NOT NULL,
    account uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    label text,
    expires_at timestamp with time zone,
    revoked_at timestamp with time zone,
    last_used timestamp with time zone,
    kind text DEFAULT 'bearer'::text NOT NULL
);


--
-- Name: txn; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.txn (
    tenant_id uuid NOT NULL,
    id bigint NOT NULL,
    at timestamp with time zone DEFAULT now() NOT NULL,
    account uuid,
    seq bigint,
    module text,
    function text,
    tool text
);


--
-- Name: txn_audit; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.txn_audit (
    tenant_id uuid NOT NULL,
    txn bigint NOT NULL,
    seq integer NOT NULL,
    depth integer NOT NULL,
    module text,
    function text,
    identity uuid NOT NULL,
    action text NOT NULL,
    target text
);


--
-- Name: txn_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.txn_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: upload; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.upload (
    id text NOT NULL,
    tenant_id uuid NOT NULL,
    account uuid NOT NULL,
    state text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    sha256 text,
    size bigint,
    expect_sha256 text,
    consumed_txn bigint,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    media_type text,
    filename text
);


--
-- Name: upload_part; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.upload_part (
    upload_id text NOT NULL,
    n integer NOT NULL,
    sha256 text NOT NULL,
    size bigint NOT NULL
);


--
-- Name: wopi_buffer; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.wopi_buffer (
    tenant_id uuid NOT NULL,
    object_id uuid NOT NULL,
    sha256 text NOT NULL,
    size bigint NOT NULL,
    media_type text NOT NULL,
    lease_id text NOT NULL,
    account uuid NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: wopi_session; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.wopi_session (
    tenant_id uuid NOT NULL,
    hash text NOT NULL,
    account uuid NOT NULL,
    object_id uuid NOT NULL,
    mode text NOT NULL,
    expires_at timestamp with time zone NOT NULL
);


--
-- Name: purge_log id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purge_log ALTER COLUMN id SET DEFAULT nextval('public.purge_log_id_seq'::regclass);


--
-- Name: r_base_groupmembership_group seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_base_groupmembership_group ALTER COLUMN seq SET DEFAULT nextval('public.r_base_groupmembership_group_seq_seq'::regclass);


--
-- Name: r_base_groupmembership_member seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_base_groupmembership_member ALTER COLUMN seq SET DEFAULT nextval('public.r_base_groupmembership_member_seq_seq'::regclass);


--
-- Name: r_base_room_parent seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_base_room_parent ALTER COLUMN seq SET DEFAULT nextval('public.r_base_room_parent_seq_seq'::regclass);


--
-- Name: r_fibu_journalline_account seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_fibu_journalline_account ALTER COLUMN seq SET DEFAULT nextval('public.r_fibu_journalline_account_seq_seq'::regclass);


--
-- Name: r_fibu_journalline_entry seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_fibu_journalline_entry ALTER COLUMN seq SET DEFAULT nextval('public.r_fibu_journalline_entry_seq_seq'::regclass);


--
-- Name: r_legacy_sheet_folder seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_legacy_sheet_folder ALTER COLUMN seq SET DEFAULT nextval('public.r_legacy_sheet_folder_seq_seq'::regclass);


--
-- Name: r_sample_mailattachment_mail seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_mailattachment_mail ALTER COLUMN seq SET DEFAULT nextval('public.r_sample_mailattachment_mail_seq_seq'::regclass);


--
-- Name: r_sample_task_assignees seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_task_assignees ALTER COLUMN seq SET DEFAULT nextval('public.r_sample_task_assignees_seq_seq'::regclass);


--
-- Name: r_sample_task_concerns seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_task_concerns ALTER COLUMN seq SET DEFAULT nextval('public.r_sample_task_concerns_seq_seq'::regclass);


--
-- Name: r_sample_task_editor seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_task_editor ALTER COLUMN seq SET DEFAULT nextval('public.r_sample_task_editor_seq_seq'::regclass);


--
-- Data for Name: assignment; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.assignment VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'b5fdccef-6b28-462d-a634-b34cfa965372', 'base:admin', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', 3, NULL);
INSERT INTO public.assignment VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'e6bcd110-4dfa-46ca-9b8a-cf1a87651506', 'base:admin', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', 9, NULL);
INSERT INTO public.assignment VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dab4f0ad-85a0-4820-bf0d-bd72c52e5a93', 'legacy:limited', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 60, NULL);
INSERT INTO public.assignment VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6bc01b16-b2e8-476b-a6bd-c745a7c85197', 'legacy:editor', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 61, NULL);
INSERT INTO public.assignment VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '2359bbf8-5ab0-4316-bd7a-b32d83591674', 'base:reader', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 62, NULL);
INSERT INTO public.assignment VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd24cc8f7-91c7-4ffd-b497-3cb6e4f5ed9b', 'legacy:limited', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 96, NULL);
INSERT INTO public.assignment VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '65b7a55c-27a3-44af-b1fd-d522212e1d76', 'legacy:editor', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 97, NULL);
INSERT INTO public.assignment VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '13360721-4f2a-40b3-bfeb-3b258afecd29', 'base:reader', '510895bb-fd1e-48b9-8013-021fdfde61df', 98, NULL);


--
-- Data for Name: blob; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: content; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', '8446e508a4da5677a0090292177a20068adb8fcc2c048b1759c0137d7bb4926f', 'text/plain', 15, 'doc0.txt', 21, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ba494dca-819e-40e4-99c1-287b48498850', '7fecf08cfba3033fbd01f84add74aafef9dace9da9fe0bc82178a8e401ee16c2', 'text/plain', 15, 'doc2.txt', 26, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', '8b9cdc675bcc813e771c73312288f11dcd2bc93941409d13f193225520b258e3', 'text/plain', 15, 'doc3.txt', 28, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '05946482-9c72-4b06-b6c0-9d8d6fef706f', '6a276baf602689da69068319eccdaeac5e3fe133e122c5b42d698fb82d780fb6', 'text/plain', 15, 'doc4.txt', 31, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a649612b-b303-48f1-8a6b-65f2d45d32c4', '8446e508a4da5677a0090292177a20068adb8fcc2c048b1759c0137d7bb4926f', 'text/plain', 15, 'doc5.txt', 33, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', '2ee07e2456ee9d56f91952826f400d43800881e620fe3c94bfc73b4cc08d9db6', 'text/plain', 15, 'doc6.txt', 35, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f1738685-0f1e-470f-8986-211e489f15db', 'ce910ebfcb5a624b1cea20b8550fd2f747e02d38b8426fb2f2d4da902ee28139', 'text/plain', 15, 'doc7.txt', 38, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '04f3c918-cded-479d-bea4-954f33691eec', 'a765812b589c5ba0d99e8d6649bb18a8c5a6db535c1e257a7eafaac171192270', 'text/plain', 15, 'doc8.txt', 40, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', '4ea29b0cec373a6e56012c4b895de55bd8f2e82b084ea20e409fab40d54033e5', 'text/plain', 15, 'doc9.txt', 42, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '3ffc0c09-f927-4440-ac45-b61cef73c94b', '8446e508a4da5677a0090292177a20068adb8fcc2c048b1759c0137d7bb4926f', 'text/plain', 15, 'doc10.txt', 45, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', '6b16e1f4dac9d3ad702f85716fd54956d328fe375a13f6e8559704e0032a11dd', 'text/plain', 16, 'doc11.txt', 47, NULL);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', '73d343fa328666248c8f93f17566c08224692456f5ae98d15e33d2623888a34f', 'text/plain', 15, 'doc1.txt', 24, 48);
INSERT INTO public.content VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', '66ed1142ab3b2f1cdb29e8b81c9471444a5d9e6fb657a54d089073ab8bd34e27', 'text/plain', 15, NULL, 48, NULL);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', '8446e508a4da5677a0090292177a20068adb8fcc2c048b1759c0137d7bb4926f', 'text/plain', 15, 'doc0.txt', 71, NULL);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ac45fe33-f830-43a3-9d7d-51cf3bbcdb59', '8e078d5e98f2c4243d9c8ec4a8e8396394d11cd5dea4668dcaf61cb9bbd672d1', 'text/plain', 15, 'doc2.txt', 76, NULL);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', '817597ab590b1cc89d704e190a0b9c477f16459c192616ba48bbf59aab4bc1eb', 'text/plain', 15, 'doc3.txt', 78, NULL);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c8e91c0b-0c38-4f52-a8c8-7bee4b115e3a', '7df059818eee345f9582105f921f1b7b5bc8ec793631dba112e7100eee2bf3d2', 'text/plain', 15, 'doc4.txt', 81, NULL);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', '8446e508a4da5677a0090292177a20068adb8fcc2c048b1759c0137d7bb4926f', 'text/plain', 15, 'doc5.txt', 83, NULL);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', '3be0417f00b46a81888a889c741b76cd80dfda4087cd5328d090cc063f094cc8', 'text/plain', 15, 'doc1.txt', 74, 84);
INSERT INTO public.content VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', '66ed1142ab3b2f1cdb29e8b81c9471444a5d9e6fb657a54d089073ab8bd34e27', 'text/plain', 15, NULL, 84, NULL);


--
-- Data for Name: drone_error; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: filter_event; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: filter_event_gone; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: filter_event_pruned; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: generator; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.generator VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'b3fe9559-29a5-49de-bd29-f08f164caa0a', 'user', NULL, NULL, 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 'FREQ=WEEKLY', '{"room": "4b9e8dba-1a15-4df4-b75c-9afc09a01d59", "clone": true}', '{}', 'active', 0, 0, '2026-12-09 10:16:52.86334+00', '2026-12-09 10:16:52.86334+00', '2026-12-09 10:16:52.86334+00');
INSERT INTO public.generator VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'dc808441-8c2f-423a-9c1e-206d60afb07f', 'user', NULL, NULL, '83113ad4-2a04-46f0-af4a-eed74d6a4765', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 'FREQ=WEEKLY', '{"room": "65e21a50-5713-4276-92e0-e9b84e26980c", "clone": true}', '{}', 'active', 0, 0, '2026-12-09 10:16:53.175943+00', '2026-12-09 10:16:53.175943+00', '2026-12-09 10:16:53.175943+00');


--
-- Data for Name: generator_notice; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: generator_run; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: generator_template; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.generator_template VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'b3fe9559-29a5-49de-bd29-f08f164caa0a', '56517142-dc3c-4799-b573-6a33d0811510', 0, '{"types": {"sample:Task": {"status": "open", "subject": "weekly {date}"}}}');
INSERT INTO public.generator_template VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'dc808441-8c2f-423a-9c1e-206d60afb07f', 'bdbf9e54-90b7-4057-a35f-4f883c49f2c0', 0, '{"types": {"sample:Task": {"status": "open", "subject": "weekly {date}"}}}');


--
-- Data for Name: idempotency; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: instance_secret; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.instance_secret VALUES ('worker_cache', '\x0a2ce812d9a6f471fc964f5dce02d4acc9c4b6c08637c9eac20382f0e571f2d3', '2026-12-09 10:16:52.389341+00');


--
-- Data for Name: invitation; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.invitation VALUES ('86fb441d-f133-4ad5-b15f-e470648c5c01', '31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', '811d74dda8db3331242f2f030347a639455ba32b28ff67df5ef8142b02e5dc8b', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.859913+00', '2026-12-12 10:16:52.859734+00', NULL, NULL, NULL, NULL);
INSERT INTO public.invitation VALUES ('970b07ba-dfb0-4d8f-89ea-0b9c32ac7d19', 'da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 'f3b6213e0e6bccb9637e7230647961d0cf66ec44118b578276d98c2ce2b0e011', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.173466+00', '2026-12-12 10:16:53.173309+00', NULL, NULL, NULL, NULL);


--
-- Data for Name: lease; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: lease_break; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_active; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_carrier; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_held; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_install; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_install_history; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_room; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: module_version; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.module_version VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base', NULL);
INSERT INTO public.module_version VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'legacy', '1.0.0');
INSERT INTO public.module_version VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'sample', NULL);
INSERT INTO public.module_version VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base', NULL);
INSERT INTO public.module_version VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'legacy', '1.0.0');
INSERT INTO public.module_version VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'sample', NULL);


--
-- Data for Name: object; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', '00000000-0000-0000-0000-000000000000', '2026-12-09 10:16:52.391618+00', 2, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '00000000-0000-0000-0000-000000000000', '2026-12-09 10:16:52.391618+00', 2, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8a493ab1-85d4-468e-a34c-435a82c73e5f', '00000000-0000-0000-0000-000000000000', '2026-12-09 10:16:52.391618+00', 2, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', '00000000-0000-0000-0000-000000000000', '2026-12-09 10:16:52.431039+00', 8, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '00000000-0000-0000-0000-000000000000', '2026-12-09 10:16:52.431039+00', 8, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '49e16e64-236a-43f0-99f1-18453fbb607c', '00000000-0000-0000-0000-000000000000', '2026-12-09 10:16:52.431039+00', 8, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '44a4ed1b-8fef-4c20-914f-9af43524e292', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.489528+00', 14, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.500182+00', 15, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, '2026-12-09 10:16:52.389926+00', 1, 15);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'c52f73a4-2416-488e-929c-3b53d283392b', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.510496+00', 16, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '03838619-669e-4da0-987c-688df8dc216e', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.475909+00', 13, 16);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.534695+00', 18, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.543349+00', 19, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ba494dca-819e-40e4-99c1-287b48498850', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.568289+00', 25, 26);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ac45fe33-f830-43a3-9d7d-51cf3bbcdb59', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.958345+00', 75, 76);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.576657+00', 27, 29);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '05946482-9c72-4b06-b6c0-9d8d6fef706f', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.592205+00', 30, 31);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a649612b-b303-48f1-8a6b-65f2d45d32c4', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.609541+00', 32, 33);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.621963+00', 34, 36);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f1738685-0f1e-470f-8986-211e489f15db', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.640879+00', 37, 38);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '04f3c918-cded-479d-bea4-954f33691eec', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.652672+00', 39, 40);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.663446+00', 41, 43);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '3ffc0c09-f927-4440-ac45-b61cef73c94b', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.681511+00', 44, 45);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.971435+00', 77, 79);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.560487+00', 23, 48);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.69397+00', 46, 49);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '46dc295d-68fc-4580-8a03-8965df8e7e65', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.737516+00', 51, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6bd4a0a2-a4fb-4828-83f2-eef8d3e24bbb', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.748831+00', 52, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c8e91c0b-0c38-4f52-a8c8-7bee4b115e3a', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.988882+00', 80, 81);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '5bc65be8-7a4e-4819-bdc2-227fd0da01eb', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.760049+00', 53, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.731278+00', 50, 53);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'fb152b66-fadf-4e69-bd1b-47ee6ffa4a8f', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.775073+00', 55, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'd115715b-75b4-42f7-93cb-0bd54c520a5a', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.785836+00', 56, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cecce0ad-9ebf-4623-b6a1-be0484ff1b59', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.797127+00', 57, NULL);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.770018+00', 54, 57);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.525978+00', 17, 58);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.548385+00', 20, 58);
INSERT INTO public.object VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '65675d70-22fc-4da3-bcbc-196ea8c5e186', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.808889+00', 58, 59);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.945157+00', 73, 84);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.880796+00', 64, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.001062+00', 82, 85);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '65e21a50-5713-4276-92e0-e9b84e26980c', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.891915+00', 65, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, '2026-12-09 10:16:52.429831+00', 7, 65);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b0703096-330f-4c87-8e98-83fb5b056eb8', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.901847+00', 66, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.872264+00', 63, 66);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.915724+00', 68, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.921258+00', 69, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '1a486dea-3f82-463a-9838-9ddf743e8e78', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.046853+00', 87, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c862e01c-e3e8-4e81-8a04-eb13b7c7a2d8', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.057161+00', 88, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f399e8ba-586e-4259-9b17-c3fb91d1f98f', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.067547+00', 89, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.041164+00', 86, 89);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b6835916-8484-45f1-b00b-d409e1c771cf', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.083995+00', 91, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b391a44c-1699-4823-907b-0589e15c7c91', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.095772+00', 92, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b792df7c-ad34-4a56-abab-564b7b58e465', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.107102+00', 93, NULL);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.07822+00', 90, 93);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.910395+00', 67, 94);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.926915+00', 70, 94);
INSERT INTO public.object VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd534ec30-22f4-4f51-9d99-b242a480be8c', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:53.11884+00', 94, 95);


--
-- Data for Name: object_change; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', 13);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', 14);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', 15);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '03838619-669e-4da0-987c-688df8dc216e', 16);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 21);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 22);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', 24);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ba494dca-819e-40e4-99c1-287b48498850', 26);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 28);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 29);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '05946482-9c72-4b06-b6c0-9d8d6fef706f', 31);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a649612b-b303-48f1-8a6b-65f2d45d32c4', 33);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', 35);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', 36);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f1738685-0f1e-470f-8986-211e489f15db', 38);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '04f3c918-cded-479d-bea4-954f33691eec', 40);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', 42);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', 43);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '3ffc0c09-f927-4440-ac45-b61cef73c94b', 45);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 47);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', 48);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 49);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', 51);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', 52);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', 53);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', 55);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', 56);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', 57);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 58);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 58);
INSERT INTO public.object_change VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '65675d70-22fc-4da3-bcbc-196ea8c5e186', 59);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', 63);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', 64);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', 65);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', 66);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 71);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 72);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', 74);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ac45fe33-f830-43a3-9d7d-51cf3bbcdb59', 76);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', 78);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', 79);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c8e91c0b-0c38-4f52-a8c8-7bee4b115e3a', 81);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', 83);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', 84);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', 85);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', 87);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', 88);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', 89);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', 91);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', 92);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', 93);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 94);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 94);
INSERT INTO public.object_change VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd534ec30-22f4-4f51-9d99-b242a480be8c', 95);


--
-- Data for Name: object_state; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 1, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 2, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 2, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8a493ab1-85d4-468e-a34c-435a82c73e5f', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 2, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 7, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 8, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 8, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '49e16e64-236a-43f0-99f1-18453fbb607c', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 8, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '03838619-669e-4da0-987c-688df8dc216e', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 13, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '44a4ed1b-8fef-4c20-914f-9af43524e292', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 14, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 15, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'c52f73a4-2416-488e-929c-3b53d283392b', '03838619-669e-4da0-987c-688df8dc216e', NULL, 16, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 17, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 18, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 19, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', '03838619-669e-4da0-987c-688df8dc216e', NULL, 20, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 23, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ba494dca-819e-40e4-99c1-287b48498850', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', NULL, 25, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 'c52f73a4-2416-488e-929c-3b53d283392b', NULL, 27, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '05946482-9c72-4b06-b6c0-9d8d6fef706f', '03838619-669e-4da0-987c-688df8dc216e', NULL, 30, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a649612b-b303-48f1-8a6b-65f2d45d32c4', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 32, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', NULL, 34, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f1738685-0f1e-470f-8986-211e489f15db', 'c52f73a4-2416-488e-929c-3b53d283392b', NULL, 37, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '04f3c918-cded-479d-bea4-954f33691eec', '03838619-669e-4da0-987c-688df8dc216e', NULL, 39, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 41, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '3ffc0c09-f927-4440-ac45-b61cef73c94b', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', NULL, 44, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 'c52f73a4-2416-488e-929c-3b53d283392b', NULL, 46, 49);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 'c52f73a4-2416-488e-929c-3b53d283392b', '2026-12-09 10:16:52.711922+00', 49, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 50, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '46dc295d-68fc-4580-8a03-8965df8e7e65', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 51, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6bd4a0a2-a4fb-4828-83f2-eef8d3e24bbb', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 52, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '5bc65be8-7a4e-4819-bdc2-227fd0da01eb', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 53, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 54, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'fb152b66-fadf-4e69-bd1b-47ee6ffa4a8f', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 55, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'd115715b-75b4-42f7-93cb-0bd54c520a5a', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 56, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cecce0ad-9ebf-4623-b6a1-be0484ff1b59', '44a4ed1b-8fef-4c20-914f-9af43524e292', NULL, 57, NULL);
INSERT INTO public.object_state VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '65675d70-22fc-4da3-bcbc-196ea8c5e186', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', NULL, 58, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 63, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 64, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '65e21a50-5713-4276-92e0-e9b84e26980c', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 65, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b0703096-330f-4c87-8e98-83fb5b056eb8', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', NULL, 66, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 67, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 68, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 69, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', NULL, 70, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 73, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ac45fe33-f830-43a3-9d7d-51cf3bbcdb59', '65e21a50-5713-4276-92e0-e9b84e26980c', NULL, 75, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', 'b0703096-330f-4c87-8e98-83fb5b056eb8', NULL, 77, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c8e91c0b-0c38-4f52-a8c8-7bee4b115e3a', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', NULL, 80, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 82, 85);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', '2026-12-09 10:16:53.019794+00', 85, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 86, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '1a486dea-3f82-463a-9838-9ddf743e8e78', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 87, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c862e01c-e3e8-4e81-8a04-eb13b7c7a2d8', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 88, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f399e8ba-586e-4259-9b17-c3fb91d1f98f', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 89, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 90, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b6835916-8484-45f1-b00b-d409e1c771cf', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 91, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b391a44c-1699-4823-907b-0589e15c7c91', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 92, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b792df7c-ad34-4a56-abab-564b7b58e465', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', NULL, 93, NULL);
INSERT INTO public.object_state VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd534ec30-22f4-4f51-9d99-b242a480be8c', '65e21a50-5713-4276-92e0-e9b84e26980c', NULL, 94, NULL);


--
-- Data for Name: object_type; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', 'base:Room', false, NULL, 1, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', 'base:Group', false, NULL, 2, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 'base:Person', false, NULL, 2, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 'base:PersonAccount', false, NULL, 2, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8a493ab1-85d4-468e-a34c-435a82c73e5f', 'base:GroupMembership', false, NULL, 2, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', 'base:Room', false, NULL, 7, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', 'base:Group', false, NULL, 8, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 'base:Person', false, NULL, 8, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 'base:PersonAccount', false, NULL, 8, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '49e16e64-236a-43f0-99f1-18453fbb607c', 'base:GroupMembership', false, NULL, 8, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '03838619-669e-4da0-987c-688df8dc216e', 'base:Room', false, NULL, 13, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '44a4ed1b-8fef-4c20-914f-9af43524e292', 'base:Room', false, NULL, 14, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', 'base:Room', false, NULL, 15, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'c52f73a4-2416-488e-929c-3b53d283392b', 'base:Room', false, NULL, 16, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 'base:Person', false, NULL, 17, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 'base:PersonAccount', false, NULL, 17, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 'base:Person', false, NULL, 18, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 'base:PersonAccount', false, NULL, 18, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 'base:Person', false, NULL, 19, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 'base:PersonAccount', false, NULL, 19, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 'sample:Document', false, NULL, 20, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', 'sample:Document', false, NULL, 23, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ba494dca-819e-40e4-99c1-287b48498850', 'sample:Document', false, NULL, 25, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 'sample:Document', false, NULL, 27, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '05946482-9c72-4b06-b6c0-9d8d6fef706f', 'sample:Document', false, NULL, 30, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a649612b-b303-48f1-8a6b-65f2d45d32c4', 'sample:Document', false, NULL, 32, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', 'sample:Document', false, NULL, 34, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f1738685-0f1e-470f-8986-211e489f15db', 'sample:Document', false, NULL, 37, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '04f3c918-cded-479d-bea4-954f33691eec', 'sample:Document', false, NULL, 39, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', 'sample:Document', false, NULL, 41, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '3ffc0c09-f927-4440-ac45-b61cef73c94b', 'sample:Document', false, NULL, 44, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 'sample:Document', false, NULL, 46, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', 'legacy:Folder', false, NULL, 50, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '46dc295d-68fc-4580-8a03-8965df8e7e65', 'legacy:Sheet', false, NULL, 51, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6bd4a0a2-a4fb-4828-83f2-eef8d3e24bbb', 'legacy:Sheet', false, NULL, 52, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '5bc65be8-7a4e-4819-bdc2-227fd0da01eb', 'legacy:Sheet', false, NULL, 53, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', 'legacy:Folder', false, NULL, 54, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'fb152b66-fadf-4e69-bd1b-47ee6ffa4a8f', 'legacy:Sheet', false, NULL, 55, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'd115715b-75b4-42f7-93cb-0bd54c520a5a', 'legacy:Sheet', false, NULL, 56, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cecce0ad-9ebf-4623-b6a1-be0484ff1b59', 'legacy:Sheet', false, NULL, 57, NULL);
INSERT INTO public.object_type VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '65675d70-22fc-4da3-bcbc-196ea8c5e186', 'sample:Task', false, NULL, 58, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', 'base:Room', false, NULL, 63, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', 'base:Room', false, NULL, 64, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '65e21a50-5713-4276-92e0-e9b84e26980c', 'base:Room', false, NULL, 65, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b0703096-330f-4c87-8e98-83fb5b056eb8', 'base:Room', false, NULL, 66, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 'base:Person', false, NULL, 67, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 'base:PersonAccount', false, NULL, 67, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 'base:Person', false, NULL, 68, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 'base:PersonAccount', false, NULL, 68, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 'base:Person', false, NULL, 69, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 'base:PersonAccount', false, NULL, 69, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 'sample:Document', false, NULL, 70, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', 'sample:Document', false, NULL, 73, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ac45fe33-f830-43a3-9d7d-51cf3bbcdb59', 'sample:Document', false, NULL, 75, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', 'sample:Document', false, NULL, 77, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c8e91c0b-0c38-4f52-a8c8-7bee4b115e3a', 'sample:Document', false, NULL, 80, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', 'sample:Document', false, NULL, 82, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', 'legacy:Folder', false, NULL, 86, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '1a486dea-3f82-463a-9838-9ddf743e8e78', 'legacy:Sheet', false, NULL, 87, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c862e01c-e3e8-4e81-8a04-eb13b7c7a2d8', 'legacy:Sheet', false, NULL, 88, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f399e8ba-586e-4259-9b17-c3fb91d1f98f', 'legacy:Sheet', false, NULL, 89, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', 'legacy:Folder', false, NULL, 90, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b6835916-8484-45f1-b00b-d409e1c771cf', 'legacy:Sheet', false, NULL, 91, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b391a44c-1699-4823-907b-0589e15c7c91', 'legacy:Sheet', false, NULL, 92, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b792df7c-ad34-4a56-abab-564b7b58e465', 'legacy:Sheet', false, NULL, 93, NULL);
INSERT INTO public.object_type VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd534ec30-22f4-4f51-9d99-b242a480be8c', 'sample:Task', false, NULL, 94, NULL);


--
-- Data for Name: profile; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.profile VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:admin', true);
INSERT INTO public.profile VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:reader', false);
INSERT INTO public.profile VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:person-clerk', false);
INSERT INTO public.profile VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'legacy:limited', false);
INSERT INTO public.profile VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'legacy:editor', false);
INSERT INTO public.profile VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'sample:mail-clerk', false);
INSERT INTO public.profile VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:admin', true);
INSERT INTO public.profile VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:reader', false);
INSERT INTO public.profile VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:person-clerk', false);
INSERT INTO public.profile VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'legacy:limited', false);
INSERT INTO public.profile VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'legacy:editor', false);
INSERT INTO public.profile VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'sample:mail-clerk', false);


--
-- Data for Name: profile_include; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: profile_right; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:admin', 0, '+', '{read,write,create,place,remove,delete,grant}', '{*}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:reader', 0, '+', '{read}', '{*}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:person-clerk', 0, '+', '{write,create,delete}', '{base:Person,base:Company}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'base:person-clerk', 1, '+', '{place,remove}', '{*}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'legacy:limited', 0, '+', '{read,write}', '{legacy:Sheet}', '8e38ab7e-55e2-4082-82a2-e681381d4820', 'title = ''open''');
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'legacy:limited', 1, 'block', '{delete}', '{legacy:Sheet}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'legacy:editor', 0, '+', '{read,write,create,delete}', '{legacy:Folder,legacy:Sheet}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'sample:mail-clerk', 0, '+', '{write,create,delete}', '{sample:Mail,sample:MailAttachment,sample:Document}', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:admin', 0, '+', '{read,write,create,place,remove,delete,grant}', '{*}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:reader', 0, '+', '{read}', '{*}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:person-clerk', 0, '+', '{write,create,delete}', '{base:Person,base:Company}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'base:person-clerk', 1, '+', '{place,remove}', '{*}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'legacy:limited', 0, '+', '{read,write}', '{legacy:Sheet}', '93645813-4996-4793-a88f-8acd9ba2bba9', 'title = ''open''');
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'legacy:limited', 1, 'block', '{delete}', '{legacy:Sheet}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'legacy:editor', 0, '+', '{read,write,create,delete}', '{legacy:Folder,legacy:Sheet}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);
INSERT INTO public.profile_right VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'sample:mail-clerk', 0, '+', '{write,create,delete}', '{sample:Mail,sample:MailAttachment,sample:Document}', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL);


--
-- Data for Name: purge_log; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: r_base_groupmembership_group; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.r_base_groupmembership_group VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'd37699eb-ea35-4974-980c-bb96c70d3a8e', '8a493ab1-85d4-468e-a34c-435a82c73e5f', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', NULL, 2, NULL, 1);
INSERT INTO public.r_base_groupmembership_group VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4cf9b2b4-e242-4b79-9154-e1ab7f6954d2', '49e16e64-236a-43f0-99f1-18453fbb607c', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', NULL, 8, NULL, 2);


--
-- Data for Name: r_base_groupmembership_member; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.r_base_groupmembership_member VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '22668012-ac9b-4255-b9d4-3df95c471685', '8a493ab1-85d4-468e-a34c-435a82c73e5f', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', NULL, 2, NULL, 1);
INSERT INTO public.r_base_groupmembership_member VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b3e7e60e-b7ca-4595-b8e3-497ad0513ae9', '49e16e64-236a-43f0-99f1-18453fbb607c', '83113ad4-2a04-46f0-af4a-eed74d6a4765', NULL, 8, NULL, 2);


--
-- Data for Name: r_base_room_parent; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.r_base_room_parent VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'b0c6529a-c945-474c-8c89-9b80cf7cd186', '03838619-669e-4da0-987c-688df8dc216e', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 13, NULL, 1);
INSERT INTO public.r_base_room_parent VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '77b98a14-8d67-46e0-9710-d32642e6e47f', '44a4ed1b-8fef-4c20-914f-9af43524e292', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 14, NULL, 2);
INSERT INTO public.r_base_room_parent VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '478a1444-a17d-4e2b-a9d1-b3f166bc76e3', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', '8e38ab7e-55e2-4082-82a2-e681381d4820', NULL, 15, NULL, 3);
INSERT INTO public.r_base_room_parent VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '87adb5b2-fb5a-4ea2-b5a3-cf9cf8ee8116', 'c52f73a4-2416-488e-929c-3b53d283392b', '03838619-669e-4da0-987c-688df8dc216e', NULL, 16, NULL, 4);
INSERT INTO public.r_base_room_parent VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '0ddaf9b1-0787-4d68-be11-b520524b9781', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 63, NULL, 5);
INSERT INTO public.r_base_room_parent VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c6f68761-2da4-4757-b886-2edd502348d7', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 64, NULL, 6);
INSERT INTO public.r_base_room_parent VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'be5168cb-a0da-4ca1-836f-3ca1fe1dd7d8', '65e21a50-5713-4276-92e0-e9b84e26980c', '93645813-4996-4793-a88f-8acd9ba2bba9', NULL, 65, NULL, 7);
INSERT INTO public.r_base_room_parent VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ebc0caf1-ef89-4202-8227-f793589b25b8', 'b0703096-330f-4c87-8e98-83fb5b056eb8', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', NULL, 66, NULL, 8);


--
-- Data for Name: r_fibu_journalline_account; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: r_fibu_journalline_entry; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: r_legacy_sheet_folder; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.r_legacy_sheet_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '7546f0e8-0dde-4c42-a5ce-de82ceae34e5', '46dc295d-68fc-4580-8a03-8965df8e7e65', '206317d9-e8bf-42e5-b77e-f42444010bbc', NULL, 51, NULL, 1);
INSERT INTO public.r_legacy_sheet_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'add6e88c-67d0-46fb-a020-ac96e8ae9401', '6bd4a0a2-a4fb-4828-83f2-eef8d3e24bbb', '206317d9-e8bf-42e5-b77e-f42444010bbc', NULL, 52, NULL, 2);
INSERT INTO public.r_legacy_sheet_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '88c27e4f-b15b-4a81-ba8d-12fe9673b1ef', '5bc65be8-7a4e-4819-bdc2-227fd0da01eb', '206317d9-e8bf-42e5-b77e-f42444010bbc', NULL, 53, NULL, 3);
INSERT INTO public.r_legacy_sheet_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '915f738c-f401-4ea5-a244-c82db2430e65', 'fb152b66-fadf-4e69-bd1b-47ee6ffa4a8f', '64fb527b-9be2-4a88-b877-76be7eaad896', NULL, 55, NULL, 4);
INSERT INTO public.r_legacy_sheet_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f467fb53-39c3-4b57-8b06-8b439f75a29a', 'd115715b-75b4-42f7-93cb-0bd54c520a5a', '64fb527b-9be2-4a88-b877-76be7eaad896', NULL, 56, NULL, 5);
INSERT INTO public.r_legacy_sheet_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '08704a60-286f-4668-9167-ecabb226067a', 'cecce0ad-9ebf-4623-b6a1-be0484ff1b59', '64fb527b-9be2-4a88-b877-76be7eaad896', NULL, 57, NULL, 6);
INSERT INTO public.r_legacy_sheet_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a474cb1b-8737-4fb2-afd8-0a2ad534295c', '1a486dea-3f82-463a-9838-9ddf743e8e78', 'ff825d6a-f206-4508-99fb-d28f88b62008', NULL, 87, NULL, 7);
INSERT INTO public.r_legacy_sheet_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '2e4bc5d2-22a4-4e9b-9b9a-cc30378dc38e', 'c862e01c-e3e8-4e81-8a04-eb13b7c7a2d8', 'ff825d6a-f206-4508-99fb-d28f88b62008', NULL, 88, NULL, 8);
INSERT INTO public.r_legacy_sheet_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'e6f2f936-3118-4297-b8ad-0b386109e069', 'f399e8ba-586e-4259-9b17-c3fb91d1f98f', 'ff825d6a-f206-4508-99fb-d28f88b62008', NULL, 89, NULL, 9);
INSERT INTO public.r_legacy_sheet_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '04947bf8-668b-469a-9224-9931e31f313a', 'b6835916-8484-45f1-b00b-d409e1c771cf', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', NULL, 91, NULL, 10);
INSERT INTO public.r_legacy_sheet_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '106f718d-331e-48d5-804c-7b77eeae6d64', 'b391a44c-1699-4823-907b-0589e15c7c91', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', NULL, 92, NULL, 11);
INSERT INTO public.r_legacy_sheet_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '048f0d22-ef95-4b30-8a2e-f172fda06b72', 'b792df7c-ad34-4a56-abab-564b7b58e465', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', NULL, 93, NULL, 12);


--
-- Data for Name: r_sample_mailattachment_mail; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: r_sample_task_assignees; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.r_sample_task_assignees VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '2535e295-10cb-435f-93db-3e842a1808fe', '65675d70-22fc-4da3-bcbc-196ea8c5e186', '9fa9fb06-030b-4508-b67c-619bc79bb9de', NULL, 58, NULL, 1);
INSERT INTO public.r_sample_task_assignees VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '81907351-6313-4958-ae1c-026c6bc6344f', 'd534ec30-22f4-4f51-9d99-b242a480be8c', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', NULL, 94, NULL, 2);


--
-- Data for Name: r_sample_task_concerns; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.r_sample_task_concerns VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8754a760-52e2-4310-90c8-4ea644bdadbf', '65675d70-22fc-4da3-bcbc-196ea8c5e186', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', NULL, 58, NULL, 1);
INSERT INTO public.r_sample_task_concerns VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4de85225-1c21-4259-8873-10f061d253e6', 'd534ec30-22f4-4f51-9d99-b242a480be8c', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', NULL, 94, NULL, 2);


--
-- Data for Name: r_sample_task_editor; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: schedule_run; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: schema_state; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.schema_state VALUES ('9880ddb1909f2d4ce6ac128c1a13a6c7d1326001b6b2ea023e31fccf2d6cf492', '2026-12-09 10:16:52.386029+00');


--
-- Data for Name: server_instance; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.server_instance VALUES (1, '0f8683f2455b30ddafdbe1ac25c58ef73a7e8eb3a2953e317754c75faff7f096', '', '2026-12-09 10:16:52.466679+00', '2026-12-09 10:16:52.466857+00');


--
-- Data for Name: t_base_account; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_account VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 2, NULL, NULL, 'admin', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 8, NULL, NULL, 'admin', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 17, NULL, NULL, 'lea', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 18, NULL, NULL, 'max', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 19, NULL, NULL, 'ina', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 67, NULL, NULL, 'lea', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 68, NULL, NULL, 'max', NULL, NULL);
INSERT INTO public.t_base_account VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 69, NULL, NULL, 'ina', NULL, NULL);


--
-- Data for Name: t_base_agentaccount; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_base_carrier; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_carrier VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', 2, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 2, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', 8, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 8, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 17, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 18, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 19, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 67, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 68, NULL, NULL);
INSERT INTO public.t_base_carrier VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 69, NULL, NULL);


--
-- Data for Name: t_base_company; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_base_droneaccount; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_base_droneconfig; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_base_group; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_group VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ad6c3761-301b-4b6a-8034-4d54debf41ba', 2, NULL, NULL, 'admins');
INSERT INTO public.t_base_group VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '7601bd2f-4b2f-4a91-9474-ed1da9cbdf93', 8, NULL, NULL, 'admins');


--
-- Data for Name: t_base_groupmembership; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_groupmembership VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8a493ab1-85d4-468e-a34c-435a82c73e5f', 2, NULL, NULL);
INSERT INTO public.t_base_groupmembership VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '49e16e64-236a-43f0-99f1-18453fbb607c', 8, NULL, NULL);


--
-- Data for Name: t_base_person; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_person VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 2, NULL, NULL, 'admin', NULL, NULL);
INSERT INTO public.t_base_person VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 8, NULL, NULL, 'admin', NULL, NULL);
INSERT INTO public.t_base_person VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 17, NULL, NULL, 'lea-acme', 'Lea', NULL);
INSERT INTO public.t_base_person VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 18, NULL, NULL, 'max-acme', 'Max', NULL);
INSERT INTO public.t_base_person VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 19, NULL, NULL, 'ina-acme', 'Ina', NULL);
INSERT INTO public.t_base_person VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 67, NULL, NULL, 'lea-beta', 'Lea', NULL);
INSERT INTO public.t_base_person VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 68, NULL, NULL, 'max-beta', 'Max', NULL);
INSERT INTO public.t_base_person VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 69, NULL, NULL, 'ina-beta', 'Ina', NULL);


--
-- Data for Name: t_base_personaccount; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_personaccount VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 2, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 8, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '9fa9fb06-030b-4508-b67c-619bc79bb9de', 17, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', 18, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '1185bcc2-2583-4b3f-8980-5a9584f9a765', 19, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f7a6beb1-c723-46d1-b2b8-9eb09e50380f', 67, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', 68, NULL, NULL);
INSERT INTO public.t_base_personaccount VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '510895bb-fd1e-48b9-8013-021fdfde61df', 69, NULL, NULL);


--
-- Data for Name: t_base_room; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_base_room VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8e38ab7e-55e2-4082-82a2-e681381d4820', 1, NULL, NULL, 'root');
INSERT INTO public.t_base_room VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '93645813-4996-4793-a88f-8acd9ba2bba9', 7, NULL, NULL, 'root');
INSERT INTO public.t_base_room VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '03838619-669e-4da0-987c-688df8dc216e', 13, NULL, NULL, 'acme room 0');
INSERT INTO public.t_base_room VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '44a4ed1b-8fef-4c20-914f-9af43524e292', 14, NULL, NULL, 'acme room 1');
INSERT INTO public.t_base_room VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '4b9e8dba-1a15-4df4-b75c-9afc09a01d59', 15, NULL, NULL, 'acme room 2');
INSERT INTO public.t_base_room VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'c52f73a4-2416-488e-929c-3b53d283392b', 16, NULL, NULL, 'acme sub');
INSERT INTO public.t_base_room VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f325ac8e-064d-49e2-bf01-ba26483b16c1', 63, NULL, NULL, 'beta room 0');
INSERT INTO public.t_base_room VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '5eb59e5c-7c27-437b-b9a4-01f21c5397e5', 64, NULL, NULL, 'beta room 1');
INSERT INTO public.t_base_room VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '65e21a50-5713-4276-92e0-e9b84e26980c', 65, NULL, NULL, 'beta room 2');
INSERT INTO public.t_base_room VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b0703096-330f-4c87-8e98-83fb5b056eb8', 66, NULL, NULL, 'beta sub');


--
-- Data for Name: t_fibu_journalentry; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_fibu_journalline; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_fibu_ledgeraccount; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_legacy_folder; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_legacy_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '206317d9-e8bf-42e5-b77e-f42444010bbc', 50, NULL, NULL, 'acme folder 0');
INSERT INTO public.t_legacy_folder VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '64fb527b-9be2-4a88-b877-76be7eaad896', 54, NULL, NULL, 'acme folder 1');
INSERT INTO public.t_legacy_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ff825d6a-f206-4508-99fb-d28f88b62008', 86, NULL, NULL, 'beta folder 0');
INSERT INTO public.t_legacy_folder VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c0bd6564-d4e8-42d5-84dd-e6124f00dcf0', 90, NULL, NULL, 'beta folder 1');


--
-- Data for Name: t_legacy_sheet; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_legacy_sheet VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '46dc295d-68fc-4580-8a03-8965df8e7e65', 51, NULL, NULL, 'open');
INSERT INTO public.t_legacy_sheet VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6bd4a0a2-a4fb-4828-83f2-eef8d3e24bbb', 52, NULL, NULL, 'sheet 1');
INSERT INTO public.t_legacy_sheet VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '5bc65be8-7a4e-4819-bdc2-227fd0da01eb', 53, NULL, NULL, 'sheet 2');
INSERT INTO public.t_legacy_sheet VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'fb152b66-fadf-4e69-bd1b-47ee6ffa4a8f', 55, NULL, NULL, 'open');
INSERT INTO public.t_legacy_sheet VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'd115715b-75b4-42f7-93cb-0bd54c520a5a', 56, NULL, NULL, 'sheet 1');
INSERT INTO public.t_legacy_sheet VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'cecce0ad-9ebf-4623-b6a1-be0484ff1b59', 57, NULL, NULL, 'sheet 2');
INSERT INTO public.t_legacy_sheet VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '1a486dea-3f82-463a-9838-9ddf743e8e78', 87, NULL, NULL, 'open');
INSERT INTO public.t_legacy_sheet VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c862e01c-e3e8-4e81-8a04-eb13b7c7a2d8', 88, NULL, NULL, 'sheet 1');
INSERT INTO public.t_legacy_sheet VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'f399e8ba-586e-4259-9b17-c3fb91d1f98f', 89, NULL, NULL, 'sheet 2');
INSERT INTO public.t_legacy_sheet VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b6835916-8484-45f1-b00b-d409e1c771cf', 91, NULL, NULL, 'open');
INSERT INTO public.t_legacy_sheet VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b391a44c-1699-4823-907b-0589e15c7c91', 92, NULL, NULL, 'sheet 1');
INSERT INTO public.t_legacy_sheet VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'b792df7c-ad34-4a56-abab-564b7b58e465', 93, NULL, NULL, 'sheet 2');


--
-- Data for Name: t_sample_document; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 20, 22, NULL, 'acme document 0');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'dba20b65-ca8f-4f19-bb79-fb5e6d5a70d7', 22, NULL, NULL, 'acme document 0 (2)');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a6a8c7d1-3d33-43f7-a2eb-b44053b6dd64', 23, NULL, NULL, 'acme document 1');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'ba494dca-819e-40e4-99c1-287b48498850', 25, NULL, NULL, 'acme document 2');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 27, 29, NULL, 'acme document 3');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '6c6d24c9-641f-49e0-b45d-45b070fd5601', 29, NULL, NULL, 'acme document 3 (2)');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '05946482-9c72-4b06-b6c0-9d8d6fef706f', 30, NULL, NULL, 'acme document 4');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'a649612b-b303-48f1-8a6b-65f2d45d32c4', 32, NULL, NULL, 'acme document 5');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', 34, 36, NULL, 'acme document 6');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '8d2356e5-bf5e-48bb-a53e-e7900428f460', 36, NULL, NULL, 'acme document 6 (2)');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'f1738685-0f1e-470f-8986-211e489f15db', 37, NULL, NULL, 'acme document 7');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '04f3c918-cded-479d-bea4-954f33691eec', 39, NULL, NULL, 'acme document 8');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', 41, 43, NULL, 'acme document 9');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'e86bd983-e08c-4cdd-b89b-c997fc5b1406', 43, NULL, NULL, 'acme document 9 (2)');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '3ffc0c09-f927-4440-ac45-b61cef73c94b', 44, NULL, NULL, 'acme document 10');
INSERT INTO public.t_sample_document VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '694a81fe-3453-47c8-93af-22c538933a3e', 46, NULL, NULL, 'acme document 11');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 70, 72, NULL, 'beta document 0');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'a6d8000e-dfa0-45f9-945e-add9e57023ae', 72, NULL, NULL, 'beta document 0 (2)');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '4abdcff1-f4d7-42c6-a7bf-faecb332a795', 73, NULL, NULL, 'beta document 1');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'ac45fe33-f830-43a3-9d7d-51cf3bbcdb59', 75, NULL, NULL, 'beta document 2');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', 77, 79, NULL, 'beta document 3');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '30e1661e-68b1-4d70-94dc-4af7a078fa7c', 79, NULL, NULL, 'beta document 3 (2)');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'c8e91c0b-0c38-4f52-a8c8-7bee4b115e3a', 80, NULL, NULL, 'beta document 4');
INSERT INTO public.t_sample_document VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '177a12d0-e61e-4b05-b8d0-66734e47679d', 82, NULL, NULL, 'beta document 5');


--
-- Data for Name: t_sample_mail; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_sample_mailattachment; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: t_sample_task; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.t_sample_task VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '65675d70-22fc-4da3-bcbc-196ea8c5e186', 58, 59, NULL, 'acme task', NULL, NULL, 'open', NULL);
INSERT INTO public.t_sample_task VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '65675d70-22fc-4da3-bcbc-196ea8c5e186', 59, NULL, NULL, 'acme task', NULL, NULL, 'done', NULL);
INSERT INTO public.t_sample_task VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd534ec30-22f4-4f51-9d99-b242a480be8c', 94, 95, NULL, 'beta task', NULL, NULL, 'open', NULL);
INSERT INTO public.t_sample_task VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'd534ec30-22f4-4f51-9d99-b242a480be8c', 95, NULL, NULL, 'beta task', NULL, NULL, 'done', NULL);


--
-- Data for Name: tenant; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.tenant VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 'acme', '8e38ab7e-55e2-4082-82a2-e681381d4820', '2026-12-09 10:16:52.389926+00', false, NULL);
INSERT INTO public.tenant VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 'beta', '93645813-4996-4793-a88f-8acd9ba2bba9', '2026-12-09 10:16:52.429831+00', false, NULL);


--
-- Data for Name: tenant_clock; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.tenant_clock VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 56);
INSERT INTO public.tenant_clock VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 42);


--
-- Data for Name: tenant_sync; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.tenant_sync VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', '0f8683f2455b30ddafdbe1ac25c58ef73a7e8eb3a2953e317754c75faff7f096', true, '2026-12-09 10:16:52.404926+00', 'complete', NULL);
INSERT INTO public.tenant_sync VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '0f8683f2455b30ddafdbe1ac25c58ef73a7e8eb3a2953e317754c75faff7f096', true, '2026-12-09 10:16:52.445522+00', 'complete', NULL);


--
-- Data for Name: text_part; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: token; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.token VALUES ('c7335aa46ee029917e7073f5530b73cf64c7672d63910b810cd766382dee7372', '31645ff0-b5b5-438c-8eab-1d1395ace669', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', '2026-12-09 10:16:52.413976+00', '8854b27f-86fb-4eb1-acaf-a5c9cf474760', 'command line', '2026-12-10 10:16:52.413792+00', NULL, '2026-12-09 10:16:52.472559+00', 'bearer');
INSERT INTO public.token VALUES ('640df5899c4390df98f391c9beaf746f31b4b5e06405b3b6e834d92b4c928c90', '31645ff0-b5b5-438c-8eab-1d1395ace669', '900ea178-c3ff-41d6-b452-733d3c41c2bf', '2026-12-09 10:16:52.856092+00', '0107561b-c2bf-4dcb-a85f-57f7638b6161', 'fixture', '2027-03-09 10:16:52.855715+00', NULL, NULL, 'bearer');
INSERT INTO public.token VALUES ('516ec95b0a136367d291cc920a42a105d41ac9bab2dbbe4cc4bed65c18926868', 'da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '83113ad4-2a04-46f0-af4a-eed74d6a4765', '2026-12-09 10:16:52.454456+00', 'deea093b-b91a-45d9-a61e-ec0863f25484', 'command line', '2026-12-10 10:16:52.454252+00', NULL, '2026-12-09 10:16:52.870506+00', 'bearer');
INSERT INTO public.token VALUES ('0ec21541a9285b1e20e6cb85f697a85fc8004290922476c1c94e9e59f07437a3', 'da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', '74bcc0c6-3ec5-48ac-94f1-2e1cc2e943d2', '2026-12-09 10:16:53.169845+00', '73c55ea1-6b17-4909-90f8-be445f5079b0', 'fixture', '2027-03-09 10:16:53.169457+00', NULL, NULL, 'bearer');


--
-- Data for Name: txn; Type: TABLE DATA; Schema: public; Owner: -
--

INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 1, '2026-12-09 10:16:52.389926+00', NULL, 1, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 2, '2026-12-09 10:16:52.391618+00', '00000000-0000-0000-0000-000000000000', 2, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 3, '2026-12-09 10:16:52.40337+00', NULL, 3, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 4, '2026-12-09 10:16:52.407691+00', '00000000-0000-0000-0000-000000000000', 4, 'base', 'sync', NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 5, '2026-12-09 10:16:52.410871+00', '00000000-0000-0000-0000-000000000000', 5, 'legacy', 'sync', NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 6, '2026-12-09 10:16:52.412065+00', '00000000-0000-0000-0000-000000000000', 6, 'sample', 'sync', NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 7, '2026-12-09 10:16:52.429831+00', NULL, 1, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 8, '2026-12-09 10:16:52.431039+00', '00000000-0000-0000-0000-000000000000', 2, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 9, '2026-12-09 10:16:52.444009+00', NULL, 3, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 10, '2026-12-09 10:16:52.447922+00', '00000000-0000-0000-0000-000000000000', 4, 'base', 'sync', NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 11, '2026-12-09 10:16:52.450738+00', '00000000-0000-0000-0000-000000000000', 5, 'legacy', 'sync', NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 12, '2026-12-09 10:16:52.45216+00', '00000000-0000-0000-0000-000000000000', 6, 'sample', 'sync', NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 13, '2026-12-09 10:16:52.475909+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 7, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 14, '2026-12-09 10:16:52.489528+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 8, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 15, '2026-12-09 10:16:52.500182+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 9, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 16, '2026-12-09 10:16:52.510496+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 10, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 17, '2026-12-09 10:16:52.525978+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 11, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 18, '2026-12-09 10:16:52.534695+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 12, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 19, '2026-12-09 10:16:52.543349+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 13, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 20, '2026-12-09 10:16:52.548385+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 14, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 21, '2026-12-09 10:16:52.552556+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 15, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 22, '2026-12-09 10:16:52.55653+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 16, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 23, '2026-12-09 10:16:52.560487+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 17, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 24, '2026-12-09 10:16:52.564413+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 18, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 25, '2026-12-09 10:16:52.568289+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 19, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 26, '2026-12-09 10:16:52.572295+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 20, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 27, '2026-12-09 10:16:52.576657+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 21, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 28, '2026-12-09 10:16:52.580276+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 22, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 29, '2026-12-09 10:16:52.58639+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 23, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 30, '2026-12-09 10:16:52.592205+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 24, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 31, '2026-12-09 10:16:52.601716+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 25, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 32, '2026-12-09 10:16:52.609541+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 26, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 33, '2026-12-09 10:16:52.61544+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 27, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 34, '2026-12-09 10:16:52.621963+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 28, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 35, '2026-12-09 10:16:52.628776+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 29, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 36, '2026-12-09 10:16:52.634544+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 30, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 37, '2026-12-09 10:16:52.640879+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 31, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 38, '2026-12-09 10:16:52.647243+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 32, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 39, '2026-12-09 10:16:52.652672+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 33, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 40, '2026-12-09 10:16:52.657579+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 34, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 41, '2026-12-09 10:16:52.663446+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 35, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 42, '2026-12-09 10:16:52.669353+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 36, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 43, '2026-12-09 10:16:52.675748+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 37, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 44, '2026-12-09 10:16:52.681511+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 38, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 45, '2026-12-09 10:16:52.687466+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 39, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 46, '2026-12-09 10:16:52.69397+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 40, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 47, '2026-12-09 10:16:52.699403+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 41, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 48, '2026-12-09 10:16:52.705426+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 42, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 49, '2026-12-09 10:16:52.711922+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 43, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 50, '2026-12-09 10:16:52.731278+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 44, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 51, '2026-12-09 10:16:52.737516+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 45, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 52, '2026-12-09 10:16:52.748831+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 46, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 53, '2026-12-09 10:16:52.760049+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 47, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 54, '2026-12-09 10:16:52.770018+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 48, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 55, '2026-12-09 10:16:52.775073+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 49, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 56, '2026-12-09 10:16:52.785836+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 50, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 57, '2026-12-09 10:16:52.797127+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 51, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 58, '2026-12-09 10:16:52.808889+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 52, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 59, '2026-12-09 10:16:52.821603+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 53, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 60, '2026-12-09 10:16:52.828438+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 54, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 61, '2026-12-09 10:16:52.837797+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 55, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('31645ff0-b5b5-438c-8eab-1d1395ace669', 62, '2026-12-09 10:16:52.847287+00', 'cb0be1ae-0649-4a2b-b6a8-284f550250c8', 56, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 63, '2026-12-09 10:16:52.872264+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 7, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 64, '2026-12-09 10:16:52.880796+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 8, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 65, '2026-12-09 10:16:52.891915+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 9, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 66, '2026-12-09 10:16:52.901847+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 10, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 67, '2026-12-09 10:16:52.910395+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 11, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 68, '2026-12-09 10:16:52.915724+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 12, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 69, '2026-12-09 10:16:52.921258+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 13, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 70, '2026-12-09 10:16:52.926915+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 14, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 71, '2026-12-09 10:16:52.932595+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 15, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 72, '2026-12-09 10:16:52.938422+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 16, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 73, '2026-12-09 10:16:52.945157+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 17, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 74, '2026-12-09 10:16:52.951839+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 18, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 75, '2026-12-09 10:16:52.958345+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 19, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 76, '2026-12-09 10:16:52.964386+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 20, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 77, '2026-12-09 10:16:52.971435+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 21, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 78, '2026-12-09 10:16:52.977401+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 22, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 79, '2026-12-09 10:16:52.982963+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 23, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 80, '2026-12-09 10:16:52.988882+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 24, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 81, '2026-12-09 10:16:52.994606+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 25, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 82, '2026-12-09 10:16:53.001062+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 26, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 83, '2026-12-09 10:16:53.006921+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 27, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 84, '2026-12-09 10:16:53.013307+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 28, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 85, '2026-12-09 10:16:53.019794+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 29, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 86, '2026-12-09 10:16:53.041164+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 30, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 87, '2026-12-09 10:16:53.046853+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 31, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 88, '2026-12-09 10:16:53.057161+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 32, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 89, '2026-12-09 10:16:53.067547+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 33, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 90, '2026-12-09 10:16:53.07822+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 34, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 91, '2026-12-09 10:16:53.083995+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 35, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 92, '2026-12-09 10:16:53.095772+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 36, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 96, '2026-12-09 10:16:53.140439+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 40, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 93, '2026-12-09 10:16:53.107102+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 37, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 97, '2026-12-09 10:16:53.149163+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 41, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 94, '2026-12-09 10:16:53.11884+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 38, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 98, '2026-12-09 10:16:53.159399+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 42, NULL, NULL, NULL);
INSERT INTO public.txn VALUES ('da0ae25c-6db5-4a1a-b7e5-4805534eb2ed', 95, '2026-12-09 10:16:53.133282+00', '83113ad4-2a04-46f0-af4a-eed74d6a4765', 39, NULL, NULL, NULL);


--
-- Data for Name: txn_audit; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: upload; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: upload_part; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: wopi_buffer; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Data for Name: wopi_session; Type: TABLE DATA; Schema: public; Owner: -
--



--
-- Name: filter_event_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.filter_event_seq', 1, false);


--
-- Name: purge_log_id_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.purge_log_id_seq', 1, false);


--
-- Name: r_base_groupmembership_group_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_base_groupmembership_group_seq_seq', 2, true);


--
-- Name: r_base_groupmembership_member_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_base_groupmembership_member_seq_seq', 2, true);


--
-- Name: r_base_room_parent_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_base_room_parent_seq_seq', 8, true);


--
-- Name: r_fibu_journalline_account_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_fibu_journalline_account_seq_seq', 1, false);


--
-- Name: r_fibu_journalline_entry_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_fibu_journalline_entry_seq_seq', 1, false);


--
-- Name: r_legacy_sheet_folder_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_legacy_sheet_folder_seq_seq', 12, true);


--
-- Name: r_sample_mailattachment_mail_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_sample_mailattachment_mail_seq_seq', 1, false);


--
-- Name: r_sample_task_assignees_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_sample_task_assignees_seq_seq', 2, true);


--
-- Name: r_sample_task_concerns_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_sample_task_concerns_seq_seq', 2, true);


--
-- Name: r_sample_task_editor_seq_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.r_sample_task_editor_seq_seq', 1, false);


--
-- Name: server_generation; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.server_generation', 1, true);


--
-- Name: txn_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.txn_seq', 98, true);


--
-- Name: assignment assignment_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.assignment
    ADD CONSTRAINT assignment_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: blob blob_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.blob
    ADD CONSTRAINT blob_pkey PRIMARY KEY (sha256);


--
-- Name: content content_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.content
    ADD CONSTRAINT content_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: filter_event_gone filter_event_gone_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.filter_event_gone
    ADD CONSTRAINT filter_event_gone_pkey PRIMARY KEY (tenant_id, filter);


--
-- Name: filter_event_pruned filter_event_pruned_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.filter_event_pruned
    ADD CONSTRAINT filter_event_pruned_pkey PRIMARY KEY (tenant_id);


--
-- Name: filter_event filter_event_tenant_seq; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.filter_event
    ADD CONSTRAINT filter_event_tenant_seq PRIMARY KEY (tenant_id, seq);


--
-- Name: generator_notice generator_notice_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.generator_notice
    ADD CONSTRAINT generator_notice_pkey PRIMARY KEY (tenant_id, generator_id);


--
-- Name: generator generator_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.generator
    ADD CONSTRAINT generator_pkey PRIMARY KEY (tenant_id, id);


--
-- Name: generator_run generator_run_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.generator_run
    ADD CONSTRAINT generator_run_pkey PRIMARY KEY (tenant_id, generator_id, due);


--
-- Name: generator_template generator_template_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.generator_template
    ADD CONSTRAINT generator_template_pkey PRIMARY KEY (tenant_id, generator_id, id);


--
-- Name: idempotency idempotency_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.idempotency
    ADD CONSTRAINT idempotency_pkey PRIMARY KEY (tenant_id, account, key);


--
-- Name: instance_secret instance_secret_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.instance_secret
    ADD CONSTRAINT instance_secret_pkey PRIMARY KEY (name);


--
-- Name: invitation invitation_hash_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.invitation
    ADD CONSTRAINT invitation_hash_key UNIQUE (hash);


--
-- Name: invitation invitation_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.invitation
    ADD CONSTRAINT invitation_pkey PRIMARY KEY (id);


--
-- Name: lease lease_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.lease
    ADD CONSTRAINT lease_pkey PRIMARY KEY (tenant_id, id, object_id);


--
-- Name: module_active module_active_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_active
    ADD CONSTRAINT module_active_pkey PRIMARY KEY (tenant_id, name);


--
-- Name: module_carrier module_carrier_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_carrier
    ADD CONSTRAINT module_carrier_pkey PRIMARY KEY (tenant_id, name);


--
-- Name: module_held module_held_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_held
    ADD CONSTRAINT module_held_pkey PRIMARY KEY (tenant_id, catalog, module);


--
-- Name: module_install_history module_install_history_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_install_history
    ADD CONSTRAINT module_install_history_pkey PRIMARY KEY (name, sha256);


--
-- Name: module_install module_install_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_install
    ADD CONSTRAINT module_install_pkey PRIMARY KEY (name);


--
-- Name: module_room module_room_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_room
    ADD CONSTRAINT module_room_pkey PRIMARY KEY (tenant_id, name);


--
-- Name: module_version module_version_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.module_version
    ADD CONSTRAINT module_version_pkey PRIMARY KEY (tenant_id, name);


--
-- Name: object_change object_change_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.object_change
    ADD CONSTRAINT object_change_pkey PRIMARY KEY (tenant_id, object_id, txn);


--
-- Name: object object_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.object
    ADD CONSTRAINT object_pkey PRIMARY KEY (tenant_id, id);


--
-- Name: object_state object_state_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.object_state
    ADD CONSTRAINT object_state_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: object_type object_type_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.object_type
    ADD CONSTRAINT object_type_pkey PRIMARY KEY (tenant_id, object_id, type_name, valid_from);


--
-- Name: profile_include profile_include_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.profile_include
    ADD CONSTRAINT profile_include_pkey PRIMARY KEY (tenant_id, profile, includes);


--
-- Name: profile profile_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.profile
    ADD CONSTRAINT profile_pkey PRIMARY KEY (tenant_id, name);


--
-- Name: profile_right profile_right_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.profile_right
    ADD CONSTRAINT profile_right_pkey PRIMARY KEY (tenant_id, profile, idx);


--
-- Name: purge_log purge_log_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.purge_log
    ADD CONSTRAINT purge_log_pkey PRIMARY KEY (id);


--
-- Name: r_base_groupmembership_group r_base_groupmembership_group_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_base_groupmembership_group
    ADD CONSTRAINT r_base_groupmembership_group_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_base_groupmembership_member r_base_groupmembership_member_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_base_groupmembership_member
    ADD CONSTRAINT r_base_groupmembership_member_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_base_room_parent r_base_room_parent_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_base_room_parent
    ADD CONSTRAINT r_base_room_parent_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_fibu_journalline_account r_fibu_journalline_account_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_fibu_journalline_account
    ADD CONSTRAINT r_fibu_journalline_account_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_fibu_journalline_entry r_fibu_journalline_entry_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_fibu_journalline_entry
    ADD CONSTRAINT r_fibu_journalline_entry_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_legacy_sheet_folder r_legacy_sheet_folder_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_legacy_sheet_folder
    ADD CONSTRAINT r_legacy_sheet_folder_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_sample_mailattachment_mail r_sample_mailattachment_mail_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_mailattachment_mail
    ADD CONSTRAINT r_sample_mailattachment_mail_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_sample_task_assignees r_sample_task_assignees_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_task_assignees
    ADD CONSTRAINT r_sample_task_assignees_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_sample_task_concerns r_sample_task_concerns_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_task_concerns
    ADD CONSTRAINT r_sample_task_concerns_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: r_sample_task_editor r_sample_task_editor_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.r_sample_task_editor
    ADD CONSTRAINT r_sample_task_editor_pkey PRIMARY KEY (tenant_id, id, valid_from);


--
-- Name: schedule_run schedule_run_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.schedule_run
    ADD CONSTRAINT schedule_run_pkey PRIMARY KEY (tenant_id, module, op, due);


--
-- Name: schema_state schema_state_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.schema_state
    ADD CONSTRAINT schema_state_pkey PRIMARY KEY (hash);


--
-- Name: server_instance server_instance_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.server_instance
    ADD CONSTRAINT server_instance_pkey PRIMARY KEY (generation);


--
-- Name: t_base_account t_base_account_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_account
    ADD CONSTRAINT t_base_account_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_agentaccount t_base_agentaccount_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_agentaccount
    ADD CONSTRAINT t_base_agentaccount_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_carrier t_base_carrier_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_carrier
    ADD CONSTRAINT t_base_carrier_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_company t_base_company_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_company
    ADD CONSTRAINT t_base_company_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_droneaccount t_base_droneaccount_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_droneaccount
    ADD CONSTRAINT t_base_droneaccount_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_droneconfig t_base_droneconfig_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_droneconfig
    ADD CONSTRAINT t_base_droneconfig_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_group t_base_group_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_group
    ADD CONSTRAINT t_base_group_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_groupmembership t_base_groupmembership_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_groupmembership
    ADD CONSTRAINT t_base_groupmembership_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_person t_base_person_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_person
    ADD CONSTRAINT t_base_person_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_personaccount t_base_personaccount_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_personaccount
    ADD CONSTRAINT t_base_personaccount_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_base_room t_base_room_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_base_room
    ADD CONSTRAINT t_base_room_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_fibu_journalentry t_fibu_journalentry_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_fibu_journalentry
    ADD CONSTRAINT t_fibu_journalentry_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_fibu_journalline t_fibu_journalline_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_fibu_journalline
    ADD CONSTRAINT t_fibu_journalline_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_fibu_ledgeraccount t_fibu_ledgeraccount_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_fibu_ledgeraccount
    ADD CONSTRAINT t_fibu_ledgeraccount_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_legacy_folder t_legacy_folder_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_legacy_folder
    ADD CONSTRAINT t_legacy_folder_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_legacy_sheet t_legacy_sheet_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_legacy_sheet
    ADD CONSTRAINT t_legacy_sheet_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_sample_document t_sample_document_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_sample_document
    ADD CONSTRAINT t_sample_document_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_sample_mail t_sample_mail_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_sample_mail
    ADD CONSTRAINT t_sample_mail_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_sample_mailattachment t_sample_mailattachment_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_sample_mailattachment
    ADD CONSTRAINT t_sample_mailattachment_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: t_sample_task t_sample_task_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.t_sample_task
    ADD CONSTRAINT t_sample_task_pkey PRIMARY KEY (tenant_id, object_id, valid_from);


--
-- Name: tenant_clock tenant_clock_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tenant_clock
    ADD CONSTRAINT tenant_clock_pkey PRIMARY KEY (tenant_id);


--
-- Name: tenant tenant_name_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tenant
    ADD CONSTRAINT tenant_name_key UNIQUE (name);


--
-- Name: tenant tenant_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tenant
    ADD CONSTRAINT tenant_pkey PRIMARY KEY (id);


--
-- Name: tenant_sync tenant_sync_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tenant_sync
    ADD CONSTRAINT tenant_sync_pkey PRIMARY KEY (tenant_id, catalog);


--
-- Name: text_part text_part_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.text_part
    ADD CONSTRAINT text_part_pkey PRIMARY KEY (tenant_id, object_id, text_type, valid_from);


--
-- Name: token token_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.token
    ADD CONSTRAINT token_pkey PRIMARY KEY (hash);


--
-- Name: txn_audit txn_audit_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.txn_audit
    ADD CONSTRAINT txn_audit_pkey PRIMARY KEY (tenant_id, txn, seq);


--
-- Name: txn txn_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.txn
    ADD CONSTRAINT txn_pkey PRIMARY KEY (tenant_id, id);


--
-- Name: upload_part upload_part_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.upload_part
    ADD CONSTRAINT upload_part_pkey PRIMARY KEY (upload_id, n);


--
-- Name: upload upload_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.upload
    ADD CONSTRAINT upload_pkey PRIMARY KEY (id);


--
-- Name: wopi_buffer wopi_buffer_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.wopi_buffer
    ADD CONSTRAINT wopi_buffer_pkey PRIMARY KEY (tenant_id, object_id);


--
-- Name: wopi_session wopi_session_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.wopi_session
    ADD CONSTRAINT wopi_session_pkey PRIMARY KEY (hash);


--
-- Name: assignment_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX assignment_cur ON public.assignment USING btree (tenant_id, carrier) WHERE (valid_to IS NULL);


--
-- Name: drone_error_by; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX drone_error_by ON public.drone_error USING btree (tenant_id, account, at);


--
-- Name: filter_event_by; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX filter_event_by ON public.filter_event USING btree (tenant_id, filter, seq);


--
-- Name: generator_module_name; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX generator_module_name ON public.generator USING btree (tenant_id, module, name) WHERE (origin = 'module'::text);


--
-- Name: generator_owner; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX generator_owner ON public.generator USING btree (tenant_id, owner) WHERE (origin = 'user'::text);


--
-- Name: generator_run_open; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX generator_run_open ON public.generator_run USING btree (due) WHERE (done_at IS NULL);


--
-- Name: idempotency_age; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idempotency_age ON public.idempotency USING btree (created_at);


--
-- Name: invitation_account; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX invitation_account ON public.invitation USING btree (tenant_id, account);


--
-- Name: lease_object; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX lease_object ON public.lease USING btree (tenant_id, object_id);


--
-- Name: object_state_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX object_state_cur ON public.object_state USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: object_state_room; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX object_state_room ON public.object_state USING btree (tenant_id, room_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: object_state_room_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX object_state_room_id ON public.object_state USING btree (tenant_id, room_id, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: object_type_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX object_type_cur ON public.object_type USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: r_base_groupmembership_group_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_base_groupmembership_group_a ON public.r_base_groupmembership_group USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_base_groupmembership_group_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_base_groupmembership_group_b ON public.r_base_groupmembership_group USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_base_groupmembership_member_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_base_groupmembership_member_a ON public.r_base_groupmembership_member USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_base_groupmembership_member_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_base_groupmembership_member_b ON public.r_base_groupmembership_member USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_base_room_parent_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_base_room_parent_a ON public.r_base_room_parent USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_base_room_parent_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_base_room_parent_b ON public.r_base_room_parent USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_fibu_journalline_account_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_fibu_journalline_account_a ON public.r_fibu_journalline_account USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_fibu_journalline_account_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_fibu_journalline_account_b ON public.r_fibu_journalline_account USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_fibu_journalline_entry_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_fibu_journalline_entry_a ON public.r_fibu_journalline_entry USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_fibu_journalline_entry_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_fibu_journalline_entry_b ON public.r_fibu_journalline_entry USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_legacy_sheet_folder_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_legacy_sheet_folder_a ON public.r_legacy_sheet_folder USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_legacy_sheet_folder_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_legacy_sheet_folder_b ON public.r_legacy_sheet_folder USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_mailattachment_mail_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_mailattachment_mail_a ON public.r_sample_mailattachment_mail USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_mailattachment_mail_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_mailattachment_mail_b ON public.r_sample_mailattachment_mail USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_task_assignees_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_task_assignees_a ON public.r_sample_task_assignees USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_task_assignees_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_task_assignees_b ON public.r_sample_task_assignees USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_task_concerns_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_task_concerns_a ON public.r_sample_task_concerns USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_task_concerns_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_task_concerns_b ON public.r_sample_task_concerns USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_task_editor_a; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_task_editor_a ON public.r_sample_task_editor USING btree (tenant_id, a_id) WHERE (valid_to IS NULL);


--
-- Name: r_sample_task_editor_b; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX r_sample_task_editor_b ON public.r_sample_task_editor USING btree (tenant_id, b_id) WHERE (valid_to IS NULL);


--
-- Name: schedule_run_open; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX schedule_run_open ON public.schedule_run USING btree (due) WHERE (done_at IS NULL);


--
-- Name: t_base_account_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_account_cur ON public.t_base_account USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_account_login_u; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_account_login_u ON public.t_base_account USING btree (tenant_id, login) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_account_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_account_order ON public.t_base_account USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_agentaccount_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_agentaccount_cur ON public.t_base_agentaccount USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_agentaccount_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_agentaccount_order ON public.t_base_agentaccount USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_carrier_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_carrier_cur ON public.t_base_carrier USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_carrier_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_carrier_order ON public.t_base_carrier USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_company_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_company_cur ON public.t_base_company USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_company_name_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_company_name_i ON public.t_base_company USING btree (tenant_id, name, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_company_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_company_order ON public.t_base_company USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_droneaccount_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_droneaccount_cur ON public.t_base_droneaccount USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_droneaccount_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_droneaccount_order ON public.t_base_droneaccount USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_droneconfig_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_droneconfig_cur ON public.t_base_droneconfig USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_droneconfig_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_droneconfig_order ON public.t_base_droneconfig USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_group_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_group_cur ON public.t_base_group USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_group_name_u; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_group_name_u ON public.t_base_group USING btree (tenant_id, name) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_group_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_group_order ON public.t_base_group USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_groupmembership_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_groupmembership_cur ON public.t_base_groupmembership USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_groupmembership_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_groupmembership_order ON public.t_base_groupmembership USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_person_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_person_cur ON public.t_base_person USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_person_lastname_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_person_lastname_i ON public.t_base_person USING btree (tenant_id, "lastName", object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_person_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_person_order ON public.t_base_person USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_personaccount_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_personaccount_cur ON public.t_base_personaccount USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_personaccount_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_personaccount_order ON public.t_base_personaccount USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_room_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_base_room_cur ON public.t_base_room USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_base_room_name_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_room_name_i ON public.t_base_room USING btree (tenant_id, name, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_base_room_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_base_room_order ON public.t_base_room USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_journalentry_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_fibu_journalentry_cur ON public.t_fibu_journalentry USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_fibu_journalentry_documentdate_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_journalentry_documentdate_i ON public.t_fibu_journalentry USING btree (tenant_id, "documentDate", object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_journalentry_documentnumber_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_journalentry_documentnumber_i ON public.t_fibu_journalentry USING btree (tenant_id, "documentNumber", object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_journalentry_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_journalentry_order ON public.t_fibu_journalentry USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_journalentry_postingdate_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_journalentry_postingdate_i ON public.t_fibu_journalentry USING btree (tenant_id, "postingDate", object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_journalline_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_fibu_journalline_cur ON public.t_fibu_journalline USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_fibu_journalline_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_journalline_order ON public.t_fibu_journalline USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_ledgeraccount_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_fibu_ledgeraccount_cur ON public.t_fibu_ledgeraccount USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_fibu_ledgeraccount_kind_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_ledgeraccount_kind_i ON public.t_fibu_ledgeraccount USING btree (tenant_id, kind, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_ledgeraccount_name_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_ledgeraccount_name_i ON public.t_fibu_ledgeraccount USING btree (tenant_id, name, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_ledgeraccount_number_u; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_fibu_ledgeraccount_number_u ON public.t_fibu_ledgeraccount USING btree (tenant_id, number) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_fibu_ledgeraccount_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_fibu_ledgeraccount_order ON public.t_fibu_ledgeraccount USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_legacy_folder_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_legacy_folder_cur ON public.t_legacy_folder USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_legacy_folder_name_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_legacy_folder_name_i ON public.t_legacy_folder USING btree (tenant_id, name, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_legacy_folder_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_legacy_folder_order ON public.t_legacy_folder USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_legacy_sheet_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_legacy_sheet_cur ON public.t_legacy_sheet USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_legacy_sheet_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_legacy_sheet_order ON public.t_legacy_sheet USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_legacy_sheet_title_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_legacy_sheet_title_i ON public.t_legacy_sheet USING btree (tenant_id, title, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_document_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_sample_document_cur ON public.t_sample_document USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_sample_document_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_document_order ON public.t_sample_document USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_document_title_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_document_title_i ON public.t_sample_document USING btree (tenant_id, title, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_mail_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_sample_mail_cur ON public.t_sample_mail USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_sample_mail_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_mail_order ON public.t_sample_mail USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_mail_receivedat_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_mail_receivedat_i ON public.t_sample_mail USING btree (tenant_id, "receivedAt", object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_mail_sender_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_mail_sender_i ON public.t_sample_mail USING btree (tenant_id, sender, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_mail_subject_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_mail_subject_i ON public.t_sample_mail USING btree (tenant_id, subject, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_mailattachment_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_sample_mailattachment_cur ON public.t_sample_mailattachment USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_sample_mailattachment_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_mailattachment_order ON public.t_sample_mailattachment USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_task_cur; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX t_sample_task_cur ON public.t_sample_task USING btree (tenant_id, object_id) WHERE (valid_to IS NULL);


--
-- Name: t_sample_task_due_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_task_due_i ON public.t_sample_task USING btree (tenant_id, due, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_task_order; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_task_order ON public.t_sample_task USING btree (tenant_id, valid_from, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_task_status_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_task_status_i ON public.t_sample_task USING btree (tenant_id, status, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: t_sample_task_subject_i; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX t_sample_task_subject_i ON public.t_sample_task USING btree (tenant_id, subject, object_id) WHERE ((valid_to IS NULL) AND (deleted_at IS NULL));


--
-- Name: text_part_trgm; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX text_part_trgm ON public.text_part USING gin (content public.gin_trgm_ops) WHERE (valid_to IS NULL);


--
-- Name: token_account; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX token_account ON public.token USING btree (tenant_id, account);


--
-- Name: token_id; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX token_id ON public.token USING btree (id);


--
-- Name: txn_seq_per_tenant; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX txn_seq_per_tenant ON public.txn USING btree (tenant_id, seq) WHERE (seq IS NOT NULL);


--
-- Name: upload_expiry; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX upload_expiry ON public.upload USING btree (expires_at);


--
-- Name: upload_owner; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX upload_owner ON public.upload USING btree (tenant_id, account, state);


--
-- PostgreSQL database dump complete
--


