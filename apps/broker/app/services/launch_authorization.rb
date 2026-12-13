require "digest"

class LaunchAuthorization
  CLAIMS = %w[aud jti project compartment policy_revision iat exp repository command cpus memory_mib lease_seconds].sort.freeze
  OPERATION_ID = /\A[0-9a-f]{32}\z/
  MAX_LIFETIME = 300
  MAX_COMMAND_BYTES = 4096

  class Invalid < StandardError; end

  attr_reader :digest

  def initialize(token, settings)
    @claims = CompactJws.verify(token, settings.operator_key)
    unless @claims.is_a?(Hash) && @claims.keys.sort == CLAIMS &&
        @claims["jti"].is_a?(String) && OPERATION_ID.match?(@claims["jti"]) && @claims["aud"] == settings.broker_id
      raise Invalid
    end
    @digest = Digest::SHA256.hexdigest(token)
  rescue CompactJws::Invalid
    raise Invalid
  end

  def operation_id = @claims.fetch("jti")
  def cpus = @claims.fetch("cpus")
  def memory_mib = @claims.fetch("memory_mib")
  def lease_seconds = @claims.fetch("lease_seconds")

  def authorize!(settings, now)
    issued_at, expires_at = @claims.values_at("iat", "exp")
    unless issued_at.is_a?(Integer) && expires_at.is_a?(Integer) && issued_at <= now && now < expires_at && (1..MAX_LIFETIME).cover?(expires_at - issued_at)
      raise Invalid
    end

    unless @claims.values_at("project", "compartment", "policy_revision", "repository") == [settings.project, settings.compartment, settings.policy_revision, settings.repository]
      raise Invalid
    end

    command = @claims.fetch("command")
    unless command.is_a?(String) && command.bytesize <= MAX_COMMAND_BYTES && command.valid_encoding? && command.present? && !command.include?("\0") &&
        integer_in?(cpus, BrokerSettings::CPU_RANGE.begin, settings.max_cpus) &&
        integer_in?(memory_mib, BrokerSettings::MEMORY_RANGE.begin, settings.max_memory_mib) &&
        integer_in?(lease_seconds, BrokerSettings::LEASE_RANGE.begin, settings.max_lease_seconds)
      raise Invalid
    end
  end

  def lease_claims(settings, sandbox_id, now)
    @claims.slice("jti", "repository", "command", "cpus", "memory_mib").merge(
      "aud" => settings.runtime_id, "sub" => sandbox_id, "iat" => now, "exp" => now + lease_seconds
    )
  end

  private

  def integer_in?(value, minimum, maximum)
    value.is_a?(Integer) && value.between?(minimum, maximum)
  end
end
