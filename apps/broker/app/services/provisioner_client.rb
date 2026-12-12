require "net/http"

class ProvisionerClient
  MAX_REPLY_BYTES = 4096

  class Unconfirmed < StandardError; end

  def initialize(settings)
    @uri = settings.provisioner_uri
    @token = settings.provisioner_token
  end

  def start_sandbox(lease)
    request = Net::HTTP::Post.new(@uri)
    request["Authorization"] = "Bearer #{@token}"
    request["Content-Type"] = "application/json"
    request["Accept"] = "application/json"
    request.body = JSON.generate("lease" => lease.signed_lease)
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
            raise Unconfirmed if body.bytesize + chunk.bytesize > MAX_REPLY_BYTES
            body << chunk
          end
        end
      end
    end
    result = CompactJws.parse_json(body)
    unless result.is_a?(Hash) && result["sandbox_id"] == lease.sandbox_id && %w[running exited].include?(result["status"])
      raise Unconfirmed
    end
    result.fetch("status")
  rescue Timeout::Error, SocketError, SystemCallError, IOError, Net::ProtocolError, OpenSSL::SSL::SSLError, JSON::ParserError
    raise Unconfirmed
  end
end
