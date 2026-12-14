require_relative "../support/placements_test_case"

class GrantPoliciesTest < PlacementsTest
  def sample_policy
    {
      "sandbox" => {
        "granted" => {"cpu" => 2, "memory" => "4GiB", "surfaces" => ["owned"]},
        "requestable" => {"cpu" => 16, "memory" => "32GiB", "surfaces" => ["owned", "elastic"]}
      },
      "env" => {
        "GH_TOKEN" => {
          "connection" => "acme-github",
          "repositories" => ["acme/web-app"],
          "permissions" => {"contents" => "write", "pull_requests" => "write"}
        }
      },
      "mcp" => {
        "sentry" => {
          "connection" => "acme-sentry",
          "granted" => ["list_issues", "get_issue"],
          "requestable" => ["resolve_issue"]
        },
        "linear" => {
          "connection" => "acme-linear",
          "granted" => ["list_issues"],
          "requestable" => ["create_issue"]
        }
      }
    }
  end

  test "requires dispatcher bearer authentication on policy evaluation" do
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp", toolkit: "sentry", tool: "list_issues"})
    assert_error 401, "unauthorized"
    assert_equal "Bearer", response.headers["WWW-Authenticate"]
    assert_equal "no-store", response.headers["Cache-Control"]

    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp", toolkit: "sentry", tool: "list_issues"}),
      headers: headers("wrong-token")
    assert_error 401, "unauthorized"
  end

  test "evaluates MCP tools in strict granted -> requestable -> forbidden order" do
    # 1. Granted tool -> allow
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp", toolkit: "sentry", tool: "list_issues"}),
      headers: headers
    assert_response :ok
    assert_equal "no-store", response.headers["Cache-Control"]
    assert_equal(
      {"decision" => "allow", "classification" => "granted", "offer_access_request" => false},
      response.parsed_body
    )

    # 2. Requestable tool -> refuse + offer access request
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp", toolkit: "sentry", tool: "resolve_issue"}),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "requestable", "offer_access_request" => true},
      response.parsed_body
    )

    # 3. Omitted tool -> forbidden (refuse without prompt)
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp", toolkit: "sentry", tool: "delete_project"}),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )

    # Omitted toolkit -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp", toolkit: "datadog", tool: "list_monitors"}),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )

    # Omitted capability -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "database", action: "query"}),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )

    # Overlapping tool present in both granted and requestable evaluates as granted first
    overlapping = {
      "mcp" => {
        "sentry" => {
          "granted" => ["list_issues"],
          "requestable" => ["list_issues", "resolve_issue"]
        }
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: overlapping, use: {capability: "mcp", toolkit: "sentry", tool: "list_issues"}),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "allow", "classification" => "granted", "offer_access_request" => false},
      response.parsed_body
    )
  end

  test "evaluates compute dimension policies including outstanding reservations" do
    # Fits granted scope
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "sandbox", cpu: 2, memory: "4GiB", surfaces: ["owned"]}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "allow", "classification" => "granted", "offer_access_request" => false},
      response.parsed_body
    )

    # Fits granted scope with memory_mib and single surface alias
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "sandbox", cpu: 1, memory_mib: 2048, surface: "owned"},
        reservations: {cpu: 1, memory: "2GiB"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "allow", "classification" => "granted", "offer_access_request" => false},
      response.parsed_body
    )

    # Exceeds granted when combined with reservations, but fits requestable
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "sandbox", cpu: 2, memory: "4GiB", surface: "owned"},
        reservations: {cpu: 2, memory: "2GiB"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "requestable", "offer_access_request" => true},
      response.parsed_body
    )

    # Elastic surface is requestable, not granted
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "sandbox", cpu: 2, memory: "4GiB", surface: "elastic"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "requestable", "offer_access_request" => true},
      response.parsed_body
    )

    # Exceeds requestable total -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "sandbox", cpu: 12, memory: "16GiB", surface: "elastic"},
        reservations: {cpu: 8, memory: "4GiB"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )

    # Unknown surface -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "sandbox", cpu: 1, memory: "1GiB", surface: "untrusted"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )
  end

  test "evaluates grants.env entries without offering access requests" do
    # Matching env var, repository, and permissions -> granted
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {
          capability: "env",
          env_var: "GH_TOKEN",
          repository: "acme/web-app",
          permissions: {"contents" => "read"}
        }
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "allow", "classification" => "granted", "offer_access_request" => false},
      response.parsed_body
    )

    # Wrong repository -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "env", env_var: "GH_TOKEN", repository: "acme/secrets"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )

    # Escalated permission -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {
          capability: "env",
          env_var: "GH_TOKEN",
          repository: "acme/web-app",
          permissions: {"contents" => "admin"}
        }
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )

    # Omitted env var -> forbidden
    post "/v1/policies/evaluate",
      params: JSON.generate(
        grants: sample_policy,
        use: {capability: "env", env_var: "AWS_SECRET_ACCESS_KEY"}
      ),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "refuse", "classification" => "forbidden", "offer_access_request" => false},
      response.parsed_body
    )
  end

  test "rejects requestable on grants.env and sandbox: true entries fail-closed with 422" do
    # requestable on grants.env.<VAR>
    env_entry_requestable = {
      "env" => {
        "GH_TOKEN" => {
          "connection" => "acme-github",
          "repositories" => ["acme/web-app"],
          "requestable" => {"repositories" => ["acme/other"]}
        }
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: env_entry_requestable, use: {capability: "env", env_var: "GH_TOKEN"}),
      headers: headers
    assert_error 422, "sandbox_requestable_forbidden"

    # requestable directly under grants.env
    env_top_requestable = {
      "env" => {
        "requestable" => {"GH_TOKEN" => {"connection" => "acme-github"}}
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: env_top_requestable, use: {capability: "env", env_var: "GH_TOKEN"}),
      headers: headers
    assert_error 422, "sandbox_requestable_forbidden"

    # sandbox: true with requestable on an MCP toolkit
    mcp_sandbox_requestable = {
      "mcp" => {
        "sentry" => {
          "sandbox" => true,
          "granted" => ["list_issues"],
          "requestable" => ["resolve_issue"]
        }
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: mcp_sandbox_requestable, use: {capability: "mcp", toolkit: "sentry", tool: "list_issues"}),
      headers: headers
    assert_error 422, "sandbox_requestable_forbidden"

    # sandbox: true with requestable on a generic capability
    generic_sandbox_requestable = {
      "git" => {
        "sandbox" => true,
        "granted" => ["pull"],
        "requestable" => ["push"]
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: generic_sandbox_requestable, use: {capability: "git", action: "pull"}),
      headers: headers
    assert_error 422, "sandbox_requestable_forbidden"

    # sandbox: true WITHOUT requestable is allowed
    generic_sandbox_granted_only = {
      "git" => {
        "sandbox" => true,
        "granted" => ["pull"]
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: generic_sandbox_granted_only, use: {capability: "git", action: "pull"}),
      headers: headers
    assert_response :ok
    assert_equal(
      {"decision" => "allow", "classification" => "granted", "offer_access_request" => false},
      response.parsed_body
    )
  end

  test "rejects malformed requests and invalid policy structures" do
    # Unknown top-level key
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy, use: {capability: "mcp"}, extra: true),
      headers: headers
    assert_error 400, "invalid_request"

    # Missing use
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: sample_policy),
      headers: headers
    assert_error 400, "invalid_request"

    # Invalid JSON
    post "/v1/policies/evaluate", params: "{broken", headers: headers
    assert_error 400, "invalid_request"

    # Invalid memory dimension in policy
    bad_memory = {
      "sandbox" => {
        "granted" => {"cpu" => 2, "memory" => "not-a-size"}
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: bad_memory, use: {capability: "sandbox", cpu: 1}),
      headers: headers
    assert_error 422, "invalid_policy"

    # Non-boolean sandbox flag
    bad_sandbox_flag = {
      "git" => {
        "sandbox" => "yes",
        "granted" => ["pull"]
      }
    }
    post "/v1/policies/evaluate",
      params: JSON.generate(grants: bad_sandbox_flag, use: {capability: "git", action: "pull"}),
      headers: headers
    assert_error 422, "invalid_policy"
  end
end
