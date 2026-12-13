require "securerandom"

class SandboxLaunch
  class CapacityExhausted < StandardError; end
  class OperationConflict < StandardError; end

  def initialize(settings)
    @settings = settings
  end

  def call(token)
    launch = LaunchAuthorization.new(token, @settings)
    unless SandboxLease.exists?(operation_id: launch.operation_id)
      launch.authorize!(@settings, Time.now.to_i)
      if launch.resume_from
        prior = SandboxLease.authorized(@settings).find_by(session_id: launch.session_id, sandbox_id: launch.resume_from)
        raise LaunchAuthorization::Invalid unless prior&.placed_on?(@settings)
        prior.reconcile_successor!(@settings)
      end
    end
    lease = reserve(launch)
    return lease unless lease.status == "reserved"

    raise ProvisionerClient::Unconfirmed unless lease.placed_on?(@settings)
    if lease.expires_at <= Time.now.to_i
      SandboxLease.expire_due!
      return lease.reload
    end

    result = ProvisionerClient.new(@settings).start_sandbox(lease)
    lease.confirm!(result.fetch("status"), workspace_ready: result["workspace_ready"])
  end

  private

  def workspace_for(launch, sandbox_id)
    return unless launch.session_id
    unless launch.resume_from
      raise OperationConflict if SandboxLease.exists?(session_id: launch.session_id)
      return sandbox_id
    end

    prior = SandboxLease.authorized(@settings).find_by(session_id: launch.session_id, sandbox_id: launch.resume_from,
      cpus: launch.cpus, memory_mib: launch.memory_mib)
    raise LaunchAuthorization::Invalid unless prior&.placed_on?(@settings)
    recoverable = prior.status == "suspended" || (prior.status == "exited" && prior.workspace_ready)
    raise OperationConflict unless recoverable && !prior.successor?

    prior.workspace_id
  end

  def reserve(launch)
    SandboxLease.transaction do
      now = Time.now.to_i
      SandboxLease.expire_due!(now)
      existing = SandboxLease.find_by(operation_id: launch.operation_id)
      if existing
        raise OperationConflict unless existing.launch_digest == launch.digest
        raise LaunchAuthorization::Invalid unless SandboxLease.authorized(@settings).exists?(operation_id: existing.operation_id)
        next existing
      end

      launch.authorize!(@settings, now)
      ComputeCapacity.check!(@settings, now, launch.cpus, launch.memory_mib)

      sandbox_id = SecureRandom.hex(16)
      workspace_id = workspace_for(launch, sandbox_id)
      if launch.resume_from
        bound_harness_id = HarnessLease.authorized(@settings).where(session_id: launch.session_id, status: "running")
          .where.not(sandbox_id: nil).where("expires_at > ?", now).pick(:harness_id)
      end
      SandboxLease.create!(
        bound_harness_id: bound_harness_id,
        session_id: launch.session_id, workspace_id: workspace_id, resume_from: launch.resume_from,
        operation_id: launch.operation_id, sandbox_id: sandbox_id, launch_digest: launch.digest,
        project: @settings.project, compartment: @settings.compartment, policy_revision: @settings.policy_revision,
        repository: @settings.repository, runtime_id: @settings.runtime_id, provisioner_url: @settings.provisioner_uri.to_s,
        cpus: launch.cpus, memory_mib: launch.memory_mib, status: "reserved", expires_at: now + launch.lease_seconds,
        signed_lease: CompactJws.sign(launch.lease_claims(@settings, sandbox_id, workspace_id, now, bound_harness_id), @settings.lease_key)
      )
    end
  end
end
