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

  def self.record_demand!(result, bindings)
    identity = {broker_id: bindings.fetch("broker_id"), operation_id: result.fetch("operation_id")}
    candidates = where(identity).limit(2).to_a
    raise BrokerClient::Unconfirmed if candidates.size > 1

    lineage = bindings.merge("resume_from" => result.fetch("resume_from"))
    operation = candidates.first || create!(lineage.merge(identity, launch_digest: "workspace_demand"))
    unless operation.slice(*lineage.keys) == lineage && !operation.snapshot_build?
      raise BrokerClient::Unconfirmed
    end

    snapshot = operation.record_result!(result)
    raise HostedPlacement::Conflict unless BrokerClient::DEMAND_STATUSES.include?(snapshot.fetch("status"))

    snapshot.slice("sandbox_id", "status")
  end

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
