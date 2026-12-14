require_relative "../support/placements_test_case"

class StandInsTest < PlacementsTest
  setup do
    StandIn.delete_all
    Connection.delete_all
  end

  test "requires proper bearer authentication on all stand-in endpoints" do
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "acme-github")
    assert_error 401, "unauthorized"
    assert_equal "Bearer", response.headers["WWW-Authenticate"]
    assert_equal "no-store", response.headers["Cache-Control"]

    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "acme-github"),
      headers: headers("wrong-token")
    assert_error 401, "unauthorized"

    post "/v1/stand_ins/egress", params: JSON.generate({})
    assert_error 401, "unauthorized"
    assert_equal "Bearer", response.headers["WWW-Authenticate"]

    # Dispatcher token is NOT accepted as a stand-in bearer token for egress
    post "/v1/stand_ins/egress", params: JSON.generate({}), headers: headers
    assert_error 401, "unauthorized"

    post "/v1/stand_ins/sbx-1/revoke", headers: headers("wrong-token")
    assert_error 401, "unauthorized"
  end

  test "issues stand-in token, authorizes egress without leaking secrets, and enforces repository scope" do
    raw_secret = "broker-github-secret-1234567890"
    Connection.create!(
      name: "acme-github",
      compartment: "lab",
      kind: "github_app",
      service: "github",
      metadata: {"installation_id" => 99},
      secret: raw_secret
    )

    post "/v1/stand_ins",
      params: JSON.generate(
        sandbox_id: "sbx-alpha",
        env_var: "GH_TOKEN",
        connection_name: "acme-github",
        repository: "acme/web-app",
        ttl_seconds: 600
      ),
      headers: headers
    assert_response :created
    assert_equal "no-store", response.headers["Cache-Control"]

    issued = response.parsed_body
    stand_in_token = issued["token"]
    assert stand_in_token.start_with?("ap_si_")
    assert_equal "sbx-alpha", issued["sandbox_id"]
    assert_equal "lab", issued["compartment"]
    assert_equal "GH_TOKEN", issued["env_var"]
    assert_equal "acme-github", issued["connection_name"]
    assert_equal "acme/web-app", issued["repository"]
    assert_equal "active", issued["status"]
    refute issued.key?("token_digest")
    refute_includes response.body, raw_secret
    refute_includes response.body, Digest::SHA256.hexdigest(raw_secret)

    # Persisted record stores only SHA-256 digest, never plaintext token
    record = StandIn.find_by!(sandbox_id: "sbx-alpha", env_var: "GH_TOKEN")
    assert_equal Digest::SHA256.hexdigest(stand_in_token), record.token_digest
    refute_includes JSON.generate(record.as_json), stand_in_token
    refute_includes JSON.generate(record.as_json), record.token_digest

    # Stand-in token cannot be used to call dispatcher endpoints
    post "/v1/stand_ins/sbx-alpha/revoke", headers: headers(stand_in_token)
    assert_error 401, "unauthorized"

    # Egress with matching repository succeeds and never returns raw secrets
    post "/v1/stand_ins/egress",
      params: JSON.generate(repository: "acme/web-app"),
      headers: headers(stand_in_token)
    assert_response :ok
    assert_equal "no-store", response.headers["Cache-Control"]
    egress_body = response.parsed_body
    assert_equal true, egress_body["authorized"]
    assert_equal "sbx-alpha", egress_body["sandbox_id"]
    assert_equal "lab", egress_body["compartment"]
    assert_equal "GH_TOKEN", egress_body["env_var"]
    assert_equal "acme/web-app", egress_body["repository"]
    assert_equal(
      {"name" => "acme-github", "kind" => "github_app", "service" => "github", "secret_configured" => true},
      egress_body["connection"]
    )
    refute_includes response.body, raw_secret
    refute_includes response.body, Digest::SHA256.hexdigest(raw_secret)
    refute_includes response.body, stand_in_token
    refute_includes response.body, record.token_digest

    # Egress with out-of-scope repository fails closed with 403
    post "/v1/stand_ins/egress",
      params: JSON.generate(repository: "acme/other-repo"),
      headers: headers(stand_in_token)
    assert_error 403, "repository_not_authorized"

    # Egress omitting repository on a repository-scoped stand-in fails closed with 403
    post "/v1/stand_ins/egress",
      params: JSON.generate({}),
      headers: headers(stand_in_token)
    assert_error 403, "repository_not_authorized"
  end

  test "supports unscoped stand-ins and fails closed when backing connection is missing, revoked, or wrong compartment" do
    # Missing connection fails closed
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "missing-conn"),
      headers: headers
    assert_error 404, "connection_unavailable"
    assert_equal 0, StandIn.count

    # Connection in another compartment fails closed
    Connection.create!(name: "prod-github", compartment: "prod", kind: "github_app", service: "github")
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "prod-github"),
      headers: headers
    assert_error 404, "connection_unavailable"

    # Explicit cross-compartment issuance refused with 403
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", compartment: "prod", env_var: "GH_TOKEN", connection_name: "prod-github"),
      headers: headers
    assert_error 403, "compartment_not_authorized"

    # Revoked connection fails closed at issuance
    revoked_conn = Connection.create!(name: "revoked-sentry", compartment: "lab", kind: "static_token", service: "sentry")
    revoked_conn.revoke!
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "SENTRY_TOKEN", connection_name: "revoked-sentry"),
      headers: headers
    assert_error 404, "connection_unavailable"

    # Active unscoped stand-in succeeds on egress with empty body
    conn = Connection.create!(name: "acme-sentry", compartment: "lab", kind: "static_token", service: "sentry", secret: "sentry-secret")
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-2", env_var: "SENTRY_TOKEN", connection_name: "acme-sentry"),
      headers: headers
    assert_response :created
    token = response.parsed_body.fetch("token")

    post "/v1/stand_ins/egress", headers: {"Authorization" => "Bearer #{token}"}
    assert_response :ok
    assert_equal true, response.parsed_body["authorized"]
    assert_nil response.parsed_body["repository"]

    # Revoking the backing connection immediately blocks egress with 403
    conn.revoke!
    post "/v1/stand_ins/egress", headers: {"Authorization" => "Bearer #{token}"}
    assert_error 403, "connection_unavailable"
  end

  test "revokes all stand-ins for a sandbox immediately and rejects expired stand-ins" do
    Connection.create!(name: "acme-github", compartment: "lab", kind: "github_app", service: "github")
    Connection.create!(name: "acme-sentry", compartment: "lab", kind: "static_token", service: "sentry")
    Connection.create!(name: "prod-github", compartment: "prod", kind: "github_app", service: "github")

    # Issue two stand-ins for sbx-target and one for sbx-other
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-target", env_var: "GH_TOKEN", connection_name: "acme-github", ttl_seconds: 60),
      headers: headers
    assert_response :created
    target_gh_token = response.parsed_body.fetch("token")

    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-target", env_var: "SENTRY_TOKEN", connection_name: "acme-sentry", ttl_seconds: 60),
      headers: headers
    assert_response :created
    target_sentry_token = response.parsed_body.fetch("token")

    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-other", env_var: "GH_TOKEN", connection_name: "acme-github", ttl_seconds: 60),
      headers: headers
    assert_response :created
    other_token = response.parsed_body.fetch("token")

    # Stand-in with same sandbox_id in another compartment must not be affected
    other_compartment_stand_in, _ = StandIn.issue!(
      sandbox_id: "sbx-target",
      compartment: "prod",
      env_var: "GH_TOKEN",
      connection_name: "prod-github",
      ttl_seconds: 60
    )

    # Revoke sbx-target in lab compartment
    post "/v1/stand_ins/sbx-target/revoke", headers: headers
    assert_response :ok
    assert_equal(
      {"sandbox_id" => "sbx-target", "compartment" => "lab", "status" => "revoked", "revoked_count" => 2},
      response.parsed_body
    )

    # Both stand-ins for sbx-target are immediately rejected on egress
    post "/v1/stand_ins/egress", params: JSON.generate({}), headers: headers(target_gh_token)
    assert_error 401, "stand_in_revoked"
    assert_equal "Bearer", response.headers["WWW-Authenticate"]

    post "/v1/stand_ins/egress", params: JSON.generate({}), headers: headers(target_sentry_token)
    assert_error 401, "stand_in_revoked"

    # Other sandbox and other compartment remain active
    post "/v1/stand_ins/egress", params: JSON.generate({}), headers: headers(other_token)
    assert_response :ok
    assert other_compartment_stand_in.reload.active?

    # Repeated revoke is idempotent
    post "/v1/stand_ins/sbx-target/revoke", headers: headers
    assert_response :ok
    assert_equal 0, response.parsed_body["revoked_count"]

    # Expired stand-in is rejected on egress with 401
    travel 61.seconds do
      post "/v1/stand_ins/egress", params: JSON.generate({}), headers: headers(other_token)
      assert_error 401, "stand_in_expired"
      assert_equal "Bearer", response.headers["WWW-Authenticate"]
    end
  end

  test "rejects invalid stand-in parameters and malformed payloads" do
    Connection.create!(name: "acme-github", compartment: "lab", kind: "github_app", service: "github")

    # Invalid env_var (lowercase)
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "gh_token", connection_name: "acme-github"),
      headers: headers
    assert_error 422, "invalid_stand_in"

    # Invalid repository format
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "acme-github", repository: "not-a-repo"),
      headers: headers
    assert_error 422, "invalid_stand_in"

    # TTL out of bounds
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "acme-github", ttl_seconds: 0),
      headers: headers
    assert_error 422, "invalid_stand_in"

    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "acme-github", ttl_seconds: 99_999),
      headers: headers
    assert_error 422, "invalid_stand_in"

    # Unknown top-level key
    post "/v1/stand_ins",
      params: JSON.generate(sandbox_id: "sbx-1", env_var: "GH_TOKEN", connection_name: "acme-github", extra: true),
      headers: headers
    assert_error 400, "invalid_request"

    # Malformed JSON
    post "/v1/stand_ins", params: "{bad", headers: headers
    assert_error 400, "invalid_request"
  end
end
