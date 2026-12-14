class SessionState < ActiveRecord::Base
  ALLOWED_STATES = %w[running needs_input needs_approval finished failed].freeze

  validates :owner, :broker_id, :session_id, presence: true
  validates :state, inclusion: {in: ALLOWED_STATES}

  def self.record!(owner:, broker_id:, session_id:, state:, invocation_id: nil, reason: nil)
    create!(
      owner: owner,
      broker_id: broker_id,
      session_id: session_id,
      state: state,
      invocation_id: invocation_id,
      reason: reason,
      created_at: Time.current
    )
  end

  def as_api_json
    {
      "state" => state,
      "invocation_id" => invocation_id,
      "reason" => reason,
      "created_at" => created_at.utc.iso8601(6)
    }
  end
end
