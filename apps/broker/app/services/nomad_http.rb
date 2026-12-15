require "httpx"
require "logger"

module NomadHttp
  class Response < HTTPX::Response
    def initialize(...)
      super
      headers.delete("alt-svc")
    end

    def merge_headers(values)
      super
      headers.delete("alt-svc")
    end
  end

  def self.session(limit, timeout: 20, ssl: {}, **transport)
    HTTPX.plugin(:proxy).with(**transport, proxy: {uri: "http://proxy-disabled.invalid", no_proxy: "*"},
      resolver_class: :native, debug: Logger.new(nil), debug_redact: true, http1_class: BoundedHttp1, response_class: Response,
      ssl: ssl.merge(alpn_protocols: ["http/1.1"]), decompress_response_body: false,
      timeout: {connect_timeout: [3, timeout].min, total_request_timeout: timeout}, max_response_body_size: limit,
      headers: {"Accept" => "application/json", "Accept-Encoding" => "identity", "Connection" => "close"})
  end

  def self.json(reply, max_nesting: 4)
    unless /\Aapplication\/json(?:\s*;|\z)/i.match?(reply.headers["content-type"].to_s) &&
        [nil, "identity"].include?(reply.headers["content-encoding"])
      raise ProvisionerClient::Unconfirmed
    end

    CompactJws.parse_json(reply.to_s, allow_comments: false, max_nesting: max_nesting)
  end
end
