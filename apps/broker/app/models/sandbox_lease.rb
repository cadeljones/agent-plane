class SandboxLease < ActiveRecord::Base
  ACTIVE = %w[reserved starting running].freeze
  scope :active_at, ->(now) { where("expires_at > ?", now) }

  def self.authorized(settings)
    if settings.catalog
      where(policy_revision: settings.catalog.accepted_revisions)
    else
      where(project: settings.project, compartment: settings.compartment,
        policy_revision: settings.policy_revision, repository: settings.repository)
    end
  end

  def sign!(settings, now, command)
    claims = {"aud" => runtime_id, "jti" => operation_id, "sub" => sandbox_id, "iat" => now, "exp" => expires_at,
      "repository" => repository, "cpus" => cpus, "memory_mib" => memory_mib}
    if workspace_id
      token = settings.workspace_token(session_id, sandbox_id, bound_harness_id)
      workspace_claims = {"session_id" => session_id, "resume_from" => resume_from, "id" => workspace_id,
        "project" => project, "compartment" => compartment, "token_sha256" => Digest::SHA256.hexdigest(token)}
      git = GitIdentity.for_workspace(settings: settings, lease: self)
      workspace_claims["git"] = git if git
      claims["workspace"] = workspace_claims
    else
      claims["command"] = command if command
      claims["snapshot"] = {"project" => project, "compartment" => compartment, "build" => snapshot_build?}
    end
    self.signed_lease = CompactJws.sign(claims, settings.lease_key)
    save!
    self
  end

  def self.current_workspace(session)
    history = where(session_id: session)
    retained = history.where(absent_at: nil).where("status <> 'exited' OR workspace_ready IS NOT FALSE")
    retained.where.not(sandbox_id: retained.where.not(resume_from: nil).select(:resume_from)).sole
  rescue ActiveRecord::RecordNotFound
    nil
  end

  def placed_on?(settings)
    runtime_id == settings.runtime_id && provisioner_url == settings.provisioner_uri.to_s
  end

  def self.expire_due!(now = Time.now.to_i)
    where(status: ACTIVE).where("expires_at <= ?", now)
      .update_all(status: "expired", signed_lease: nil, updated_at: Time.now)
  end

  def successor?
    SandboxLease.where(resume_from: sandbox_id, absent_at: nil)
      .where("status <> 'exited' OR workspace_ready IS NOT FALSE").exists?
  end

  def reconcile_successor!(settings)
    SandboxLease.expire_due!
    successor = SandboxLease.where(resume_from: sandbox_id, status: "expired", absent_at: nil).first
    return unless successor
    raise ProvisionerClient::Unconfirmed unless successor.placed_on?(settings)

    successor.inspect_placement!(settings)
  end

  def inspect_placement!(settings)
    queried_at = Time.now.to_i
    result = ProvisionerClient.new(settings).inspect_sandbox(self)
    confirm!(result.fetch("status"), workspace_ready: result["workspace_ready"])
    result
  rescue ProvisionerClient::Absent
    raise ProvisionerClient::Unconfirmed unless workspace_id && expires_at <= queried_at && !confirmed_at
    SandboxLease.where(operation_id: operation_id, confirmed_at: nil, status: %w[reserved expired])
      .update_all(status: "expired", signed_lease: nil, absent_at: Time.now, updated_at: Time.now)
    reload
    raise ProvisionerClient::Unconfirmed unless absent_at
    {"sandbox_id" => sandbox_id, "status" => "expired"}
  end

  def confirm!(observed, workspace_ready: nil)
    eligible = case observed
    when "starting" then %w[reserved]
    when "running" then %w[reserved starting]
    when "suspended" then ACTIVE + ["expired"]
    when "exited" then ACTIVE + %w[expired exited]
    when "archived" then %w[archiving]
    else raise ProvisionerClient::Unconfirmed
    end
    SandboxLease.transaction do
      SandboxLease.expire_due!
      SandboxLease.where(operation_id: operation_id, confirmed_at: nil)
        .update_all(confirmed_at: Time.now, absent_at: nil, updated_at: Time.now)
      candidates = SandboxLease.where(operation_id: operation_id, status: eligible)
      changes = {status: observed, signed_lease: nil, updated_at: Time.now}
      if workspace_id && observed == "exited"
        raise ProvisionerClient::Unconfirmed unless [true, false].include?(workspace_ready)
        candidates = candidates.where(workspace_ready: [nil, workspace_ready])
        changes[:workspace_ready] = workspace_ready
      end
      candidates.update_all(changes)
      reload
    end
  end
end
