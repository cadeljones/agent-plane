class SandboxOperation < ActiveRecord::Base
  PLACEMENT_BINDINGS = %w[compartment policy_revision project repository].freeze
  WORKSPACE_STATUS_ADVANCES = {
    "starting" => %w[running expired suspended archived exited],
    "running" => %w[expired suspended archived exited],
    "expired" => %w[suspended archived exited],
    "suspended" => %w[archived],
    "exited" => %w[archived]
  }.freeze

  scope :confirmed, -> { where.not(sandbox_id: nil) }
  scope :workspaces, -> { where.not(session_id: nil) }

  def record_result!(result)
    with_lock do
      returned_id, returned_status = result.values_at("sandbox_id", "status")
      raise BrokerClient::Unconfirmed if sandbox_id && sandbox_id != returned_id

      self.sandbox_id = returned_id
      self.status = returned_status if status_advances?(returned_status)
      self.output ||= result.slice("exit_code", "stdout", "stderr") if result.key?("exit_code")
      save!
      snapshot
    end
  rescue ActiveRecord::RecordNotUnique
    raise BrokerClient::Unconfirmed
  end

  def workspace?
    !session_id.nil?
  end

  def sandbox_metadata
    result = {"sandbox_id" => sandbox_id, "status" => status}
    workspace? ? result.merge("session_id" => session_id, "resume_from" => resume_from) : result
  end

  def snapshot
    result = sandbox_metadata
    status == "exited" && output ? result.merge(output) : result
  end

  private

  def status_advances?(returned_status)
    return true unless status
    return WORKSPACE_STATUS_ADVANCES.fetch(status, []).include?(returned_status) if workspace?

    statuses = BrokerClient::COMMAND_STATUSES
    current_index = statuses.index(status)
    !current_index || statuses.index(returned_status) > current_index
  end
end
