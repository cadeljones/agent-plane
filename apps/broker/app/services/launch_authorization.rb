require "digest"

class LaunchAuthorization
  COMMON_CLAIMS = %w[aud jti project compartment policy_revision iat exp repository cpus memory_mib lease_seconds].freeze
  COMMAND_CLAIMS = (COMMON_CLAIMS + %w[command]).sort.freeze
  SNAPSHOT_CLAIMS = (COMMON_CLAIMS + %w[snapshot]).sort.freeze
  WORKSPACE_CLAIMS = (COMMON_CLAIMS + %w[workspace]).sort.freeze
  OPERATION_ID = /\A[0-9a-f]{32}\z/
  MAX_LIFETIME = 300
  MAX_COMMAND_BYTES = 4096

  class Invalid < StandardError; end

  attr_reader :digest

  def initialize(token, settings)
    @claims = CompactJws.verify(token, settings.operator_key)
    unless @claims.is_a?(Hash) && [COMMAND_CLAIMS, SNAPSHOT_CLAIMS, WORKSPACE_CLAIMS].include?(@claims.keys.sort) &&
        @claims["jti"].is_a?(String) && OPERATION_ID.match?(@claims["jti"]) && @claims["aud"] == settings.broker_id
      raise Invalid
    end
    @digest = Digest::SHA256.hexdigest(token)
  rescue CompactJws::Invalid
    raise Invalid
  end

  def operation_id = @claims.fetch("jti")
  def session_id = @claims.dig("workspace", "session_id")
  def resume_from = @claims.dig("workspace", "resume_from")
  def cpus = @claims.fetch("cpus")
  def memory_mib = @claims.fetch("memory_mib")
  def lease_seconds = @claims.fetch("lease_seconds")
  def snapshot_build? = @claims["snapshot"] == "build"

  def authorize!(settings, now)
    issued_at, expires_at = @claims.values_at("iat", "exp")
    unless issued_at.is_a?(Integer) && expires_at.is_a?(Integer) && issued_at <= now && now < expires_at && (1..MAX_LIFETIME).cover?(expires_at - issued_at)
      raise Invalid
    end

    unless @claims.values_at("project", "compartment", "policy_revision", "repository") == [settings.project, settings.compartment, settings.policy_revision, settings.repository]
      raise Invalid
    end

    if @claims.key?("workspace")
      workspace = @claims["workspace"]
      unless workspace.is_a?(Hash) && workspace.keys.sort == %w[resume_from session_id] &&
          session_id.is_a?(String) && OPERATION_ID.match?(session_id) &&
          (resume_from.nil? || (resume_from.is_a?(String) && OPERATION_ID.match?(resume_from)))
        raise Invalid
      end
    elsif @claims.key?("snapshot")
      raise Invalid unless snapshot_build?
    else
      command = @claims.fetch("command")
      unless command.is_a?(String) && command.bytesize <= MAX_COMMAND_BYTES && command.valid_encoding? && command.present? && !command.include?("\0")
        raise Invalid
      end
    end
    unless integer_in?(cpus, BrokerSettings::CPU_RANGE.begin, settings.max_cpus) &&
        integer_in?(memory_mib, BrokerSettings::MEMORY_RANGE.begin, settings.max_memory_mib) &&
        integer_in?(lease_seconds, BrokerSettings::LEASE_RANGE.begin, settings.max_lease_seconds) &&
        (!settings.nomad_dispatch || [cpus, memory_mib] == NomadDispatch::SANDBOX_PROFILE)
      raise Invalid
    end
  end

  def lease_claims(settings, sandbox_id, workspace_id, now, bound_harness_id)
    claims = @claims.slice("jti", "repository", "command", "cpus", "memory_mib").merge(
      "aud" => settings.runtime_id, "sub" => sandbox_id, "iat" => now, "exp" => now + lease_seconds
    )
    if workspace_id
      token = settings.workspace_token(session_id, sandbox_id, bound_harness_id)
      claims["workspace"] = @claims.fetch("workspace").merge("id" => workspace_id,
        "project" => settings.project, "compartment" => settings.compartment,
        "token_sha256" => Digest::SHA256.hexdigest(token))
    else
      claims["snapshot"] = {"project" => settings.project, "compartment" => settings.compartment, "build" => snapshot_build?}
    end
    claims
  end

  private

  def integer_in?(value, minimum, maximum)
    value.is_a?(Integer) && value.between?(minimum, maximum)
  end
end
