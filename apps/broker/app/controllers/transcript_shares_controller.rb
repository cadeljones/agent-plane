# frozen_string_literal: true

require "json"

class TranscriptSharesController < ApplicationController
  MAX_BODY_BYTES = 10 * 1024 * 1024
  MAX_DESCRIPTION_BYTES = 256
  ALLOWED_KEYS = %w[session_id compartment filename content description public].freeze
  FILENAME_FORMAT = /\A[a-zA-Z0-9._-]{1,128}\z/
  EXPECTED_SCHEMA = "agent-plane.transcript.v1".freeze

  before_action :set_no_store
  before_action :authenticate_dispatcher

  def create
    payload = read_json(MAX_BODY_BYTES)
    return unless payload

    return refuse("invalid_request", 400) unless (payload.keys - ALLOWED_KEYS).empty?

    session_id = payload["session_id"]
    compartment = payload["compartment"].presence || @settings.compartment
    filename = payload["filename"].presence || "transcript.json"
    content = payload["content"]
    description = payload["description"].is_a?(String) ? payload["description"].strip : ""
    public_gist = payload["public"] == true

    unless session_id.is_a?(String) && !session_id.strip.empty? &&
        compartment.is_a?(String) && !compartment.strip.empty? &&
        filename.is_a?(String) && FILENAME_FORMAT.match?(filename) &&
        content.is_a?(String) && !content.empty?
      return refuse("invalid_request", 400)
    end
    if payload.key?("public") && !payload["public"].nil? && payload["public"] != true && payload["public"] != false
      return refuse("invalid_request", 400)
    end
    return refuse("compartment_not_authorized", 403) unless @settings.authorized_compartment?(compartment)

    unless valid_transcript_json?(content)
      return refuse("invalid_request", 400, detail: "content must be valid #{EXPECTED_SCHEMA} JSON")
    end

    unless session_share_transcript_authorized?(session_id: session_id, compartment: compartment)
      AuditLog.record!(
        event_type: "refusal",
        session_id: session_id,
        actor: "dispatcher",
        capability: "share_transcript",
        action: "publish_gist",
        outcome: "refused",
        details: {reason: "share_transcript_not_granted", compartment: compartment}
      )
      return refuse("share_transcript_not_granted", 403, detail: "Session #{session_id} does not have grants.share_transcript enabled")
    end

    safe_desc = description.empty? ? "Agent Plane transcript #{session_id}" : description.byteslice(0, MAX_DESCRIPTION_BYTES)
    result = GithubGistPublisher.publish!(
      compartment: compartment,
      settings: @settings,
      filename: filename,
      content: content,
      description: safe_desc,
      public_gist: public_gist
    )

    AuditLog.record!(
      event_type: "decision",
      session_id: session_id,
      actor: "dispatcher",
      capability: "share_transcript",
      action: "publish_gist",
      outcome: "allowed",
      details: {
        compartment: compartment,
        connection_name: result["connection_name"],
        gist_id: result["gist_id"],
        public: result["public"]
      }
    )

    render json: {
      "gist_id" => result["gist_id"],
      "gist_url" => result["gist_url"],
      "public" => result["public"]
    }, status: :created
  rescue GithubGistPublisher::ConnectionUnavailableError, GithubGistPublisher::GistScopeError => e
    AuditLog.record!(
      event_type: "refusal",
      session_id: session_id,
      actor: "dispatcher",
      capability: "share_transcript",
      action: "publish_gist",
      outcome: "refused",
      details: {reason: e.code, compartment: compartment}
    )
    refuse(e.code, 422, detail: e.message)
  rescue GithubGistPublisher::PublishError => e
    AuditLog.record!(
      event_type: "refusal",
      session_id: session_id,
      actor: "dispatcher",
      capability: "share_transcript",
      action: "publish_gist",
      outcome: "refused",
      details: {reason: e.code, compartment: compartment}
    )
    refuse(e.code, 502, detail: e.message)
  end

  private

  def valid_transcript_json?(content)
    parsed = JSON.parse(content, max_nesting: 64)
    parsed.is_a?(Hash) && parsed["schema"] == EXPECTED_SCHEMA
  rescue JSON::ParserError
    false
  end

  def session_share_transcript_authorized?(session_id:, compartment:)
    if ActiveRecord::Base.connection.data_source_exists?("pinned_session_policies")
      policy = PinnedSessionPolicy.find_by(session_id: session_id, compartment: compartment)
      if policy
        grants = policy.resolved_grants
        return true if grants["share_transcript"] == true

        dispatcher_granted = grants.dig("dispatcher", "granted")
        return dispatcher_granted.is_a?(Array) && dispatcher_granted.include?("share_transcript")
      end
    end

    if ActiveRecord::Base.connection.data_source_exists?("mcp_tokens")
      McpToken.active.where(
        session_id: session_id,
        compartment: compartment,
        toolkit: McpToken::DISPATCHER_TOOLKIT
      ).any? { |tok| tok.tool_allowed?("share_transcript") }
    else
      false
    end
  end
end
