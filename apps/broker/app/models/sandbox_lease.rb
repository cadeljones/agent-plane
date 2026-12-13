class SandboxLease < ActiveRecord::Base
  scope :active_at, ->(now) { where("expires_at > ?", now).where.not(status: "expired") }

  def placed_on?(settings)
    runtime_id == settings.runtime_id && provisioner_url == settings.provisioner_uri.to_s
  end

  def self.expire_due!(now = Time.now.to_i)
    where(status: %w[reserved running]).where("expires_at <= ?", now)
      .update_all(status: "expired", signed_lease: nil, updated_at: Time.now)
  end
end
