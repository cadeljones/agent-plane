class SandboxOperation < ActiveRecord::Base
  scope :confirmed, -> { where.not(sandbox_id: nil) }

  def record_result!(result)
    with_lock do
      returned_id, returned_status = result.values_at("sandbox_id", "status")
      raise BrokerClient::Unconfirmed if sandbox_id && sandbox_id != returned_id

      self.sandbox_id = returned_id
      statuses = BrokerClient::STATUSES
      self.status = returned_status if !status || statuses.index(returned_status) > statuses.index(status)
      self.output ||= result.slice("exit_code", "stdout", "stderr") if result.key?("exit_code")
      save!
    end
  rescue ActiveRecord::RecordNotUnique
    raise BrokerClient::Unconfirmed
  end

  def snapshot
    attributes = {sandbox_id: sandbox_id, status: status}
    status == "exited" && output ? attributes.merge(output) : attributes
  end
end
