class SandboxOperation < ActiveRecord::Base
  PLACEMENT_BINDINGS = %w[compartment policy_revision project repository].freeze
  WORKSPACE_STATUS_ADVANCES = {
    "starting" => %w[running expired suspended archived exited],
    "running" => %w[expired suspended archived exited],
    "expired" => %w[suspended archived exited],
    "suspended" => %w[archived]
  }.freeze

  scope :confirmed, -> { where.not(sandbox_id: nil) }

  def record_result!(result)
    with_lock do
      returned_id, returned_status = result.values_at("sandbox_id", "status")
      raise BrokerClient::Unconfirmed if sandbox_id && sandbox_id != returned_id

      self.sandbox_id = returned_id
      self.status = returned_status if status_advances?(returned_status)
      self.output ||= result.slice("exit_code", "stdout", "stderr") if result.key?("exit_code")
      save!
    end
  rescue ActiveRecord::RecordNotUnique
    raise BrokerClient::Unconfirmed
  end

  def workspace_metadata
    session_id ? {"session_id" => session_id, "resume_from" => resume_from} : {}
  end

  def snapshot
    result = {"sandbox_id" => sandbox_id, "status" => status}.merge(workspace_metadata)
    status == "exited" && output ? result.merge(output) : result
  end

  private

  def status_advances?(returned_status)
    return true unless status
    return WORKSPACE_STATUS_ADVANCES.fetch(status, []).include?(returned_status) if session_id

    statuses = BrokerClient::STATUSES
    statuses.index(returned_status) > statuses.index(status)
  end
end
