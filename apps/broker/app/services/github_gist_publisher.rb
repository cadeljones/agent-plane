# frozen_string_literal: true

require "json"
require "net/http"
require "uri"

class GithubGistPublisher
  DEFAULT_API_BASE_URL = "https://api.github.com".freeze
  OPEN_TIMEOUT_SECONDS = 5
  READ_TIMEOUT_SECONDS = 20

  class Error < StandardError
    attr_reader :code

    def initialize(code, message)
      super(message)
      @code = code
    end
  end

  class ConnectionUnavailableError < Error
    def initialize(message)
      super("gist_connection_unavailable", message)
    end
  end

  class GistScopeError < Error
    def initialize(message)
      super("gist_scope_missing", message)
    end
  end

  class PublishError < Error
    def initialize(message)
      super("gist_publish_failed", message)
    end
  end

  def self.publish!(compartment:, settings:, filename:, content:, description:, public_gist: false)
    new(compartment: compartment, settings: settings).publish!(
      filename: filename,
      content: content,
      description: description,
      public_gist: public_gist
    )
  end

  def initialize(compartment:, settings:)
    @compartment = compartment
    @settings = settings
  end

  def publish!(filename:, content:, description:, public_gist: false)
    connection = resolve_connection!
    token = connection.secret.to_s
    if token.empty?
      raise ConnectionUnavailableError,
        "GitHub connection '#{connection.name}' has no secret configured for gist publishing."
    end

    api_base = resolve_api_base(connection)
    uri = URI("#{api_base.chomp("/")}/gists")
    payload = {
      "description" => description,
      "public" => public_gist == true,
      "files" => {
        filename => {"content" => content}
      }
    }

    response = post_json(uri, token: token, payload: payload)
    code = response.code.to_i
    body = parse_json(response.body)

    if code == 201 || code == 200
      gist_id = body["id"].to_s
      gist_url = body["html_url"].to_s
      if gist_id.empty? || gist_url.empty?
        raise PublishError, "GitHub Gists API returned an incomplete response (missing id or html_url)."
      end

      return {
        "gist_id" => gist_id,
        "gist_url" => gist_url,
        "public" => body["public"] == true,
        "connection_name" => connection.name
      }
    end

    if [401, 403, 404].include?(code)
      oauth_scopes = response["X-OAuth-Scopes"].to_s
      gh_message = body["message"].to_s
      scope_hint = oauth_scopes.empty? ? "" : " (token scopes: #{oauth_scopes})"
      msg_hint = gh_message.empty? ? "" : ": #{gh_message}"
      raise GistScopeError,
        "GitHub connection '#{connection.name}' failed to create gist (HTTP #{code}#{msg_hint})#{scope_hint}. " \
        "Ensure the token has the `gist` scope (classic PAT) or `Gists: write` permission (fine-grained PAT)."
    end

    gh_message = body["message"].to_s
    detail = gh_message.empty? ? "HTTP #{code}" : "HTTP #{code}: #{gh_message}"
    raise PublishError, "GitHub Gists API failed (#{detail})."
  rescue SocketError, IOError, SystemCallError, Net::OpenTimeout, Net::ReadTimeout, OpenSSL::SSL::SSLError => e
    raise PublishError, "Failed to reach GitHub Gists API: #{e.class}"
  end

  private

  def resolve_connection!
    compartments = [@compartment, @settings&.compartment].compact.uniq

    explicit_name = ENV["BROKER_TRANSCRIPT_GIST_CONNECTION"].to_s.strip
    if !explicit_name.empty?
      conn = compartments.lazy.map { |c| Connection.active.find_by(name: explicit_name, compartment: c) }.find(&:itself)
      unless conn
        raise ConnectionUnavailableError,
          "Configured BROKER_TRANSCRIPT_GIST_CONNECTION '#{explicit_name}' was not found or is revoked."
      end
      if conn.kind == "github_app"
        raise ConnectionUnavailableError,
          "Configured BROKER_TRANSCRIPT_GIST_CONNECTION '#{explicit_name}' is a GitHub App connection. " \
          "GitHub App installation tokens cannot create gists; configure a GitHub PAT with `gist` scope instead."
      end
      return conn
    end

    candidates = Connection.active
      .where(service: "github", compartment: compartments, kind: %w[static_token oauth])
      .order(:id)
      .to_a

    # Prefer connections in the session's own compartment, then gist-scoped/named ones.
    prioritized = candidates.sort_by do |conn|
      [
        conn.compartment == @compartment ? 0 : 1,
        gist_capable_hint?(conn) ? 0 : 1,
        conn.id
      ]
    end
    chosen = prioritized.find { |conn| conn.secret.to_s.present? }
    return chosen if chosen

    has_github_app = Connection.active.where(service: "github", compartment: compartments, kind: "github_app").exists?
    if has_github_app
      raise ConnectionUnavailableError,
        "No GitHub token with gist scope is configured in Broker. GitHub App installation tokens cannot create gists; " \
        "add a GitHub PAT with `gist` scope (e.g. `ap connection add github-gist --kind static_token --service github --stdin`) " \
        "or set BROKER_TRANSCRIPT_GIST_CONNECTION."
    end

    raise ConnectionUnavailableError,
      "No GitHub connection with gist scope is configured in Broker. " \
      "Add a GitHub PAT with `gist` scope (e.g. `ap connection add github-gist --kind static_token --service github --stdin`) " \
      "or set BROKER_TRANSCRIPT_GIST_CONNECTION."
  end

  def gist_capable_hint?(conn)
    return true if conn.name.to_s.downcase.include?("gist")

    meta = conn.metadata
    scopes = Array(meta["scopes"]).map { |s| s.to_s.downcase }
    return true if scopes.include?("gist") || scopes.include?("gists")

    perms = meta["permissions"]
    return true if perms.is_a?(Hash) && perms.keys.any? { |k| k.to_s.downcase == "gists" }

    false
  end

  def resolve_api_base(connection)
    ENV["BROKER_GITHUB_API_BASE_URL"].presence ||
      connection.metadata["api_base_url"].presence ||
      DEFAULT_API_BASE_URL
  end

  def post_json(uri, token:, payload:)
    http = Net::HTTP.new(uri.host, uri.port)
    http.use_ssl = uri.scheme == "https"
    http.open_timeout = OPEN_TIMEOUT_SECONDS
    http.read_timeout = READ_TIMEOUT_SECONDS

    req = Net::HTTP::Post.new(uri.request_uri)
    req["Authorization"] = "Bearer #{token}"
    req["Accept"] = "application/vnd.github+json"
    req["X-GitHub-Api-Version"] = "2022-11-28"
    req["Content-Type"] = "application/json"
    req["User-Agent"] = "agent-plane-broker"
    req.body = JSON.generate(payload)

    http.request(req)
  end

  def parse_json(raw)
    parsed = JSON.parse(raw.to_s)
    parsed.is_a?(Hash) ? parsed : {}
  rescue JSON::ParserError
    {}
  end
end
