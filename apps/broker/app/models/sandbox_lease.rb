class SandboxLease < ActiveRecord::Base
  ACTIVE = %w[reserved starting running].freeze
  scope :active_at, ->(now) { where("expires_at > ?", now).where(status: ACTIVE) }

  def self.authorized(settings)
    where(project: settings.project, compartment: settings.compartment,
      policy_revision: settings.policy_revision, repository: settings.repository)
  end

  def placed_on?(settings)
    runtime_id == settings.runtime_id && provisioner_url == settings.provisioner_uri.to_s
  end

  def self.expire_due!(now = Time.now.to_i)
    where(status: ACTIVE).where("expires_at <= ?", now)
      .update_all(status: "expired", signed_lease: nil, updated_at: Time.now)
  end

  def successor?
    SandboxLease.where(resume_from: sandbox_id).where.not(status: "exited").exists?
  end

  def confirm!(observed)
    eligible = case observed
    when "starting" then %w[reserved]
    when "running" then %w[reserved starting]
    when "suspended", "exited" then ACTIVE + ["expired"]
    when "archived" then %w[archiving]
    else raise ProvisionerClient::Unconfirmed
    end
    SandboxLease.transaction do
      SandboxLease.expire_due!
      SandboxLease.where(operation_id: operation_id, status: eligible)
        .update_all(status: observed, signed_lease: nil, updated_at: Time.now)
      reload
    end
  end
end
