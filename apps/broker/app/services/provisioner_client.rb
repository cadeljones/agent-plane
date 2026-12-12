require "net/http"

class ProvisionerClient
  MAX_OUTPUT_BYTES = 4 * 1024 * 1024

  class Unconfirmed < StandardError; end

  def initialize(settings)
    @uri = settings.provisioner_uri
    @token = settings.provisioner_token
  end

  def start_sandbox(lease)
    request = Net::HTTP::Post.new(@uri)
    request["Content-Type"] = "application/json"
    request.body = JSON.generate("lease" => lease.signed_lease)
    perform(request, lease, 4096).fetch("status")
  end

  def inspect_sandbox(lease)
    request = Net::HTTP::Get.new("#{@uri.path}/#{lease.sandbox_id}")
    result = perform(request, lease, MAX_OUTPUT_BYTES)
    return result.slice("sandbox_id", "status") if result["status"] == "running"

    unless result["exit_code"].is_a?(Integer) && result["stdout"].is_a?(String) && result["stderr"].is_a?(String)
      raise Unconfirmed
    end
    result.slice("sandbox_id", "status", "exit_code", "stdout", "stderr")
  end

  private

  def perform(request, lease, limit)
    request["Authorization"] = "Bearer #{@token}"
    request["Accept"] = "application/json"
    http = Net::HTTP.new(@uri.hostname, @uri.port, nil)
    http.use_ssl = @uri.scheme == "https"
    http.open_timeout = 3
    http.read_timeout = 15
    http.write_timeout = 3
    http.max_retries = 0

    body = +""
    Timeout.timeout(20) do
      http.start do |session|
        session.request(request) do |response|
          raise Unconfirmed unless response.code == "200"
          response.read_body do |chunk|
            raise Unconfirmed if body.bytesize + chunk.bytesize > limit
            body << chunk
          end
        end
      end
    end
    result = CompactJws.parse_json(body)
    unless result.is_a?(Hash) && result["sandbox_id"] == lease.sandbox_id && %w[running exited].include?(result["status"])
      raise Unconfirmed
    end
    result
  rescue Timeout::Error, SocketError, SystemCallError, IOError, Net::ProtocolError, OpenSSL::SSL::SSLError, JSON::ParserError
    raise Unconfirmed
  end
end
