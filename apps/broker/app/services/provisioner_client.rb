require "httpx"

class ProvisionerClient
  MAX_OUTPUT_BYTES = 4 * 1024 * 1024

  class Unconfirmed < StandardError; end
  class Absent < Unconfirmed; end

  def initialize(settings)
    uri = settings.provisioner_uri
    if uri.scheme == "unix"
      @transport = {transport: "unix", addresses: [uri.path]}
      @endpoint = "http://localhost/v1/sandboxes"
    else
      @transport = {}
      @endpoint = uri.to_s
    end
    @token = settings.provisioner_token
  end

  def start_sandbox(lease)
    result = perform(:post, @endpoint, lease, 4096, json: {lease: lease.signed_lease})
    raise Unconfirmed if result["status"] == "archived"
    result
  end

  def lifecycle(lease, action, grant)
    result = perform(:post, "#{@endpoint}/#{lease.sandbox_id}/#{action}", lease, 4096, json: {lease: grant})
    status = result.fetch("status")
    allowed = action == "archive" ? %w[archived] : %w[starting running suspended]
    raise Unconfirmed unless allowed.include?(status)
    status
  end

  def inspect_sandbox(lease)
    result = perform(:get, "#{@endpoint}/#{lease.sandbox_id}", lease, MAX_OUTPUT_BYTES)
    return result.slice("sandbox_id", "status") unless result["status"] == "exited"

    unless result["exit_code"].is_a?(Integer) && result["stdout"].is_a?(String) && result["stderr"].is_a?(String)
      raise Unconfirmed
    end
    result.slice("sandbox_id", "status", "exit_code", "stdout", "stderr", "workspace_ready")
  end

  private

  def perform(method, url, lease, limit, **options)
    session = HTTPX.with(**@transport, debug_redact: true,
      timeout: {connect_timeout: 3, total_request_timeout: 20}, max_response_body_size: limit,
      headers: {"Authorization" => "Bearer #{@token}", "Accept" => "application/json", "Connection" => "close"})
    reply = session.request(method, url, **options)
    raise Unconfirmed if reply.is_a?(HTTPX::ErrorResponse)
    if method == :get && reply.status == 404 && (reply.to_s.empty? || CompactJws.parse_json(reply.to_s) == {"error" => "unknown_sandbox"})
      raise Absent
    end
    raise Unconfirmed unless reply.status == 200

    result = CompactJws.parse_json(reply.to_s)
    allowed = lease.workspace_id ? %w[starting running suspended archived exited] : %w[running exited]
    unless result.is_a?(Hash) && result["sandbox_id"] == lease.sandbox_id && allowed.include?(result["status"])
      raise Unconfirmed
    end
    result
  rescue JSON::ParserError
    raise Unconfirmed
  ensure
    reply&.close
    session&.close
  end
end
