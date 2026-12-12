require "securerandom"

class SandboxLaunch
  class CapacityExhausted < StandardError; end
  class OperationConflict < StandardError; end

  def initialize(settings)
    @settings = settings
  end

  def call(token)
    launch = LaunchAuthorization.new(token, @settings)
    lease = reserve(launch)
    return lease unless lease.status == "reserved"

    if lease.runtime_id != @settings.runtime_id || lease.provisioner_url != @settings.provisioner_uri.to_s
      raise ProvisionerClient::Unconfirmed
    end
    if lease.expires_at <= Time.now.to_i
      SandboxLease.expire_due!
      return lease.reload
    end

    status = ProvisionerClient.new(@settings).start_sandbox(lease)
    SandboxLease.transaction do
      now = Time.now.to_i
      SandboxLease.expire_due!(now)
      eligible = status == "exited" ? %w[reserved running] : ["reserved"]
      SandboxLease.where(operation_id: lease.operation_id, status: eligible).update_all(status: status, signed_lease: nil, updated_at: Time.now)
      lease.reload
    end
  end

  private

  def reserve(launch)
    SandboxLease.transaction do
      now = Time.now.to_i
      SandboxLease.expire_due!(now)
      existing = SandboxLease.find_by(operation_id: launch.operation_id)
      if existing
        raise OperationConflict unless existing.launch_digest == launch.digest
        next existing
      end

      launch.authorize!(@settings, now)
      active = SandboxLease.active_at(now)
      used_cpus, used_memory = active.pick(Arel.sql("COALESCE(SUM(cpus), 0)"), Arel.sql("COALESCE(SUM(memory_mib), 0)"))
      if used_cpus + launch.cpus > @settings.max_cpus || used_memory + launch.memory_mib > @settings.max_memory_mib
        raise CapacityExhausted
      end

      sandbox_id = SecureRandom.hex(16)
      SandboxLease.create!(
        operation_id: launch.operation_id, sandbox_id: sandbox_id, launch_digest: launch.digest,
        project: @settings.project, compartment: @settings.compartment, policy_revision: @settings.policy_revision,
        repository: @settings.repository, runtime_id: @settings.runtime_id, provisioner_url: @settings.provisioner_uri.to_s,
        cpus: launch.cpus, memory_mib: launch.memory_mib, status: "reserved", expires_at: now + launch.lease_seconds,
        signed_lease: CompactJws.sign(launch.lease_claims(@settings, sandbox_id, now), @settings.lease_key)
      )
    end
  end
end
