class HarnessLease < ActiveRecord::Base
  ACTIVE = %w[reserved starting running stopping].freeze
  TRANSITIONS = {
    "starting" => %w[reserved],
    "running" => %w[reserved starting],
    "suspended" => ACTIVE,
    "exited" => ACTIVE
  }.freeze

  def self.authorized(settings)
    scope = where(runtime_id: settings.runtime_id, provisioner_url: settings.provisioner_uri.to_s)
    if settings.catalog
      scope.where(policy_revision: settings.catalog.accepted_revisions)
    else
      scope.where(project: settings.project, compartment: settings.compartment,
        policy_revision: settings.policy_revision, repository: settings.repository)
    end
  end

  def self.expire_due!(now = Time.now.to_i)
    where(status: ACTIVE).where("expires_at <= ?", now)
      .update_all(status: "expired", signed_lease: nil, updated_at: Time.now)
  end

  def confirm!(observed)
    HarnessLease.transaction do
      HarnessLease.expire_due!
      HarnessLease.where(id: id, status: TRANSITIONS.fetch(observed))
        .update_all(status: observed, signed_lease: nil, updated_at: Time.now)
      reload
      raise ProvisionerClient::Unconfirmed if status == "running" && observed != "running"
      self
    end
  end

  def token(settings, purpose)
    Base64.urlsafe_encode64(settings.lease_key.sign(nil, "ap-#{purpose}-v1:#{session_id}:#{harness_id}"), padding: false)
  end

  def sealed_tokens(settings)
    generation = HarnessLease.where(session_id: session_id).count + 1
    tokens = {generation: generation, pane_token: token(settings, "pane"), model_token: token(settings, "model")}
    if sandbox_id || workspace_seconds
      tokens[:tool_token] = token(settings, "session-tools")
      tokens[:handoff_key] = settings.handoff_key(session_id, harness_id)
      workspaces = SandboxLease.authorized(settings).where(session_id: session_id)
      if workspace_seconds
        tokens[:demand_key] = token(settings, "demand")
        sandbox = SandboxLease.current_workspace(session_id)
        if sandbox && SandboxLease::ACTIVE.include?(sandbox.status) && sandbox.expires_at > Time.now.to_i
          raise LaunchAuthorization::Invalid unless sandbox.placed_on?(settings) && workspaces.exists?(sandbox.id)
          tokens[:current_sandbox] = sandbox.sandbox_id
          tokens[:workspace_token] = settings.workspace_token(session_id, sandbox.sandbox_id, sandbox.bound_harness_id)
        end
      else
        sandbox = workspaces.find_by!(sandbox_id: sandbox_id)
        tokens[:workspace_token] = settings.workspace_token(session_id, sandbox_id, sandbox.bound_harness_id)
      end
    end
    cipher = OpenSSL::Cipher.new("aes-256-gcm").encrypt
    cipher.key = settings.host_key
    nonce = cipher.random_iv
    cipher.auth_data = "ap-harness-v1:#{runtime_id}:#{harness_id}"
    encrypted = cipher.update(JSON.generate(tokens)) + cipher.final
    Base64.urlsafe_encode64(nonce + encrypted + cipher.auth_tag(16), padding: false)
  end
end
