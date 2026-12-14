require "json"

class SessionEvent < ActiveRecord::Base
  EVENT_TYPES = %w[
    text_delta
    tool_call
    tool_result
    thread_title
    state_change
    invocation_complete
    error
  ].freeze
  MAX_APPEND_ATTEMPTS = 5

  def self.append!(placement:, event_type:, payload: {}, invocation_id: nil)
    append_batch!(
      placement: placement,
      entries: [{event_type: event_type, payload: payload, invocation_id: invocation_id}]
    ).first
  end

  def self.append_batch!(placement:, entries:)
    attempts = 0
    begin
      transaction do
        next_sequence = where(broker_id: placement.broker_id, session_id: placement.session_id).maximum(:sequence).to_i
        entries.map do |entry|
          next_sequence += 1
          event = create!(
            owner: placement.owner,
            broker_id: placement.broker_id,
            session_id: placement.session_id,
            invocation_id: entry[:invocation_id],
            sequence: next_sequence,
            event_type: entry[:event_type],
            harness: placement.harness,
            payload_json: JSON.generate(entry[:payload] || {})
          )
          sync_invocation!(placement, event, entry[:payload] || {})
          event
        end
      end
    rescue ActiveRecord::RecordNotUnique
      attempts += 1
      raise if attempts >= MAX_APPEND_ATTEMPTS

      retry
    end
  end

  def self.sync_invocation!(placement, event, payload)
    return unless event.invocation_id

    invocation = SessionInvocation.find_by(
      owner: placement.owner,
      broker_id: placement.broker_id,
      session_id: placement.session_id,
      invocation_id: event.invocation_id
    )
    invocation&.apply_event!(event.event_type, payload)
  end

  def payload
    JSON.parse(payload_json)
  end

  def as_api_json
    {
      "sequence" => sequence,
      "session_id" => session_id,
      "invocation_id" => invocation_id,
      "type" => event_type,
      "harness" => harness,
      "payload" => payload,
      "created_at" => created_at&.iso8601(6)
    }
  end

  def to_sse_frame
    "id: #{sequence}\nevent: #{event_type}\ndata: #{JSON.generate(as_api_json)}\n\n"
  end
end
