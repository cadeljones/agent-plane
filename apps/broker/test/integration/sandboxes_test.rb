require "test_helper"
require "tempfile"
require_relative "../support/loopback_provisioner"

class SandboxesTest < ActionDispatch::IntegrationTest
  self.use_transactional_tests = false

  setup do
    SandboxLease.delete_all
    @operator = OpenSSL::PKey.generate_key("ED25519")
    @broker = OpenSSL::PKey.generate_key("ED25519")
    @runtime_key = OpenSSL::PKey.read(@broker.public_to_pem)
    @operator_pem = Tempfile.create("broker-operator")
    @operator_pem.write(@operator.public_to_pem)
    @operator_pem.flush
    @broker_pem = Tempfile.create("broker-lease")
    @broker_pem.write(@broker.private_to_pem)
    @broker_pem.flush

    @provider = LoopbackProvisioner.new do |request|
      claims = payload(request.body.fetch("lease"))
      ["200 OK", JSON.generate(sandbox_id: claims.fetch("sub"), status: "running")]
    end
    @env = {
      "BROKER_ID" => "lab-broker", "BROKER_PROJECT" => "example", "BROKER_COMPARTMENT" => "lab",
      "BROKER_POLICY_REVISION" => "revision-1", "BROKER_REPOSITORY" => "git/git",
      "BROKER_MAX_CPUS" => "2", "BROKER_MAX_MEMORY_MIB" => "1024", "BROKER_MAX_LEASE_SECONDS" => "3600",
      "BROKER_DISPATCHER_TOKEN" => SecureRandom.hex(32), "BROKER_PROVISIONER_TOKEN" => SecureRandom.hex(32),
      "BROKER_PROVISIONER_URL" => @provider.origin, "BROKER_RUNTIME_ID" => "lab-runtime",
      "BROKER_OPERATOR_PUBLIC_KEY_FILE" => @operator_pem.path, "BROKER_LEASE_PRIVATE_KEY_FILE" => @broker_pem.path
    }
    configure
  end

  teardown do
    @provider&.stop
    [@operator_pem, @broker_pem].compact.each do |file|
      file.close
      File.unlink(file.path)
    end
    Rails.application.config.x.broker.settings = nil
  end

  test "authorizes independently and sends only the signed lease over HTTP after the reservation commits" do
    token = launch
    iat = Time.now.to_i
    @provider.replies << lambda do |request|
      lease = SandboxLease.find_by!(operation_id: payload(token).fetch("jti"))
      assert_equal "reserved", lease.status
      assert_equal lease.signed_lease, request.body.fetch("lease")
      assert_equal %w[example lab revision-1 git/git], lease.attributes.values_at("project", "compartment", "policy_revision", "repository")
      ["200 OK", JSON.generate(sandbox_id: lease.sandbox_id, status: "running")]
    end

    submit(token)
    assert_response :ok
    result = response.parsed_body
    assert_equal "running", result.fetch("status")
    assert_match(/\A[0-9a-f]{32}\z/, result.fetch("sandbox_id"))
    provider_request = @provider.requests.pop(true)
    assert_equal ["POST", "/v1/sandboxes"], [provider_request.method, provider_request.path]
    assert_equal "Bearer #{@env.fetch('BROKER_PROVISIONER_TOKEN')}", provider_request.headers.fetch("authorization")
    assert_equal ["lease"], provider_request.body.keys
    header, claims, signature = provider_request.body.fetch("lease").split(".")
    assert_equal({"alg" => "EdDSA", "typ" => "JWT"}, decode_json(header))
    assert @runtime_key.verify(nil, Base64.urlsafe_decode64(signature), "#{header}.#{claims}")
    lease_claims = decode_json(claims)
    assert_includes iat..Time.now.to_i, lease_claims.fetch("iat")
    assert_equal({
      "aud" => "lab-runtime", "jti" => payload(token).fetch("jti"), "sub" => result.fetch("sandbox_id"),
      "iat" => lease_claims.fetch("iat"), "exp" => lease_claims.fetch("iat") + 300,
      "repository" => "git/git", "command" => "printf 'hello\\n'", "cpus" => 1, "memory_mib" => 512
    }, lease_claims)

    SandboxLease.connection_pool.disconnect!
    submit(token)
    assert_response :ok
    assert_equal result, response.parsed_body
    assert @provider.requests.empty?
  end

  test "rejects caller impersonation, forged or modified launches, and unsigned overrides" do
    token = launch
    submit(token, authorization: @env.fetch("BROKER_PROVISIONER_TOKEN"))
    assert_error 401, "unauthorized"
    submit(launch(key: @broker))
    assert_error 403, "launch_not_authorized"

    header, _claims, sig = token.split(".")
    changed = Base64.urlsafe_encode64(JSON.generate(payload(token).merge("command" => "printf changed")), padding: false)
    submit("#{header}.#{changed}.#{sig}")
    assert_error 403, "launch_not_authorized"
    submit(token, extra: {"command" => "printf changed"})
    assert_error 400, "invalid_request"
    assert_empty SandboxLease.all
    assert @provider.requests.empty?
  end

  test "rejects duplicate keys, mismatched pins, invalid request shapes and out of bounds resources" do
    freeze_time
    [
      {"aud" => "wrong"}, {"project" => "wrong"}, {"compartment" => "wrong"}, {"policy_revision" => "old"},
      {"repository" => "evil/repo"}, {"jti" => "ABC"}, {"command" => "\0"}, {"command" => "x" * 4097},
      {"cpus" => 3}, {"cpus" => 1.0}, {"memory_mib" => 255}, {"memory_mib" => 2048},
      {"lease_seconds" => 3601}, {"lease_seconds" => 0}, {"extra" => "field"},
      {"exp" => Time.now.to_i}, {"exp" => Time.now.to_i + 301}, {"iat" => Time.now.to_i + 20}
    ].each do |overrides|
      submit(launch(overrides))
      assert_error 403, "launch_not_authorized"
    end
    duplicate = "{\"aud\":\"different\",#{JSON.generate(payload(launch)).delete_prefix('{')}"
    submit(sign_payload(duplicate))
    assert_error 403, "launch_not_authorized"

    post "/v1/sandboxes", params: '{"launch":"one","launch":"two"}', headers: headers
    assert_error 400, "invalid_request"
    post "/v1/sandboxes", params: '{not JSON', headers: headers
    assert_error 400, "invalid_request"
    post "/v1/sandboxes", headers: headers
    assert_error 400, "invalid_request"
    post "/v1/sandboxes?command=override", params: JSON.generate(launch: launch), headers: headers
    assert_error 400, "invalid_request"
    assert_empty SandboxLease.all
    assert @provider.requests.empty?
  end

  test "rejects a different authorization with a consumed operation ID" do
    token = launch
    submit(token)
    assert_response :ok
    @provider.requests.pop(true)
    submit(launch({"jti" => payload(token).fetch("jti"), "command" => "printf different"}))
    assert_error 409, "operation_conflict"
    assert_equal 1, SandboxLease.count
    assert @provider.requests.empty?
  end

  test "an unconfirmed reply holds all capacity and retries with identical signed bytes after reconnecting" do
    token = launch({"cpus" => 2})
    @provider.replies << ->(_request) { [nil, nil] }
    submit(token)
    assert_error 502, "provisioner_unconfirmed"
    original = @provider.requests.pop(true).body
    assert_equal "reserved", SandboxLease.sole.status

    submit(launch)
    assert_error 409, "capacity_exhausted"
    assert @provider.requests.empty?

    SandboxLease.connection_pool.disconnect!
    submit(token)
    assert_response :ok
    assert_equal original, @provider.requests.pop(true).body
    assert_equal 1, SandboxLease.count
  end

  test "retrying a consumed launch after its freshness window does not authorize another launch" do
    freeze_time do
      token = launch({"exp" => Time.now.to_i + 5})
      unused = launch({"exp" => Time.now.to_i + 5})
      @provider.replies << ->(_request) { ["503 Unavailable", ""] }
      submit(token)
      assert_error 502, "provisioner_unconfirmed"
      original = @provider.requests.pop(true).body

      travel 5.seconds
      submit(unused)
      assert_error 403, "launch_not_authorized"
      submit(token)
      assert_response :ok
      assert_equal original, @provider.requests.pop(true).body
      assert_equal 1, SandboxLease.count
    end
  end

  test "a successful reply arriving at expiry never confirms a running allocation" do
    freeze_time do
      @provider.replies << lambda do |request|
        travel 3.seconds
        ["200 OK", JSON.generate(sandbox_id: payload(request.body.fetch("lease")).fetch("sub"), status: "running")]
      end
      submit(launch({"lease_seconds" => 3}))
      assert_response :ok
      assert_equal "expired", response.parsed_body.fetch("status")
      assert_nil SandboxLease.sole.signed_lease
    end
  end

  test "wrong sandbox ID or non-200 does not release or falsely confirm a reservation" do
    token = launch
    @provider.replies << ->(_request) { ["302 Found", ""] }
    @provider.replies << ->(_request) { ["200 OK", JSON.generate(sandbox_id: SecureRandom.hex(16), status: "exited")] }
    2.times do
      submit(token)
      assert_error 502, "provisioner_unconfirmed"
      assert_equal "reserved", SandboxLease.sole.status
    end
    assert_equal 2, @provider.requests.size
  end

  test "expiry releases capacity, scrubs the lease and retains a non-relaunchable operation record" do
    freeze_time do
      token = launch({"memory_mib" => 1024, "lease_seconds" => 5})
      @provider.replies << ->(_request) { ["503 Unavailable", ""] }
      submit(token)
      assert_error 502, "provisioner_unconfirmed"
      @provider.requests.pop(true)
      lease = SandboxLease.sole

      submit(launch)
      assert_error 409, "capacity_exhausted"
      travel 5.seconds
      assert_equal 1, SandboxLease.expire_due!
      assert_equal 0, SandboxLease.expire_due!
      lease.reload
      assert_nil lease.signed_lease
      submit(token)
      assert_response :ok
      assert_equal({"sandbox_id" => lease.sandbox_id, "status" => "expired"}, response.parsed_body)
      assert @provider.requests.empty?

      submit(launch)
      assert_response :ok
      assert_equal 2, SandboxLease.count
    end
  end

  test "command exit is cached but capacity is held until lease expiry" do
    freeze_time do
      token = launch({"cpus" => 2, "lease_seconds" => 3})
      @provider.replies << ->(request) { ["200 OK", JSON.generate(sandbox_id: payload(request.body.fetch("lease")).fetch("sub"), status: "exited")] }
      submit(token)
      assert_response :ok
      assert_equal "exited", response.parsed_body.fetch("status")
      @provider.requests.pop(true)
      submit(launch)
      assert_error 409, "capacity_exhausted"
      travel 3.seconds
      submit(token)
      assert_response :ok
      assert_equal "exited", response.parsed_body.fetch("status")
      assert @provider.requests.empty?
      submit(launch)
      assert_response :ok
    end
  end

  test "distinct requests racing for the same capacity can reserve only one allocation" do
    start = Queue.new
    tokens = [launch({"cpus" => 2}), launch({"cpus" => 2})]
    results = tokens.map do |token|
      Thread.new do
        client = ActionDispatch::Integration::Session.new(Rails.application)
        start.pop
        client.post "/v1/sandboxes", params: JSON.generate(launch: token), headers: headers
        client.response.status
      end
    end
    2.times { start << true }
    assert_equal [200, 409], results.map(&:value).sort
    assert_equal 1, SandboxLease.count
    assert_equal 1, @provider.requests.size
  end

  test "does not reroute a reserved authorization to a changed target" do
    token = launch
    @provider.replies << ->(_request) { ["503 Unavailable", ""] }
    submit(token)
    assert_error 502, "provisioner_unconfirmed"
    @provider.requests.pop(true)
    @env["BROKER_RUNTIME_ID"] = "other-runtime"
    configure
    submit(token)
    assert_error 502, "provisioner_unconfirmed"
    assert @provider.requests.empty?
  end

  test "only absolute local unix sockets are valid private transports" do
    @env["BROKER_PROVISIONER_URL"] = "unix:///tmp/provisioner.sock"
    configure
    assert_equal "/tmp/provisioner.sock", BrokerSettings.current.provisioner_uri.path
    %w[unix://other/path unix:relative unix:///tmp/a?redirect=1].each do |bad|
      @env["BROKER_PROVISIONER_URL"] = bad
      assert_raises(ArgumentError) { configure }
    end
  end

  test "read returns only the recorded sandbox output under the original project and target" do
    submit(launch)
    id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    path = "/v1/sandboxes/#{id}"
    get path
    assert_error 401, "unauthorized"
    @env["BROKER_COMPARTMENT"] = "another"
    configure
    get path, headers: headers
    assert_error 404, "unknown_sandbox"
    @env["BROKER_COMPARTMENT"] = "lab"
    @env["BROKER_RUNTIME_ID"] = "other"
    configure
    get path, headers: headers
    assert_error 502, "provisioner_unconfirmed"
    assert @provider.requests.empty?
    @env["BROKER_RUNTIME_ID"] = "lab-runtime"
    configure

    output = {"sandbox_id" => id, "status" => "exited", "exit_code" => 3, "stdout" => "ok", "stderr" => ""}
    [output.merge("sandbox_id" => SecureRandom.hex(16)), output.except("stderr")].each do |bad|
      @provider.replies << ->(_) { ["200 OK", JSON.generate(bad)] }
      get path, headers: headers
      assert_error 502, "provisioner_unconfirmed"
      assert_equal "running", SandboxLease.sole.status
      @provider.requests.pop(true)
    end
    @provider.replies << ->(_) { ["200 OK", JSON.generate(output.merge("extra" => "private"))] }
    get path, headers: headers
    assert_response :ok
    assert_equal output, response.parsed_body
    assert_equal "exited", SandboxLease.sole.status
    request = @provider.requests.pop(true)
    assert_equal ["GET", path, "Bearer #{@env.fetch("BROKER_PROVISIONER_TOKEN")}"],
      [request.method, request.path, request.headers.fetch("authorization")]
  end

  test "a workspace can wake only after confirmed suspension and only with its pinned owner" do
    session = SecureRandom.hex(16)
    token = workspace_launch(session)
    @provider.replies << ->(req) { reply(payload(req.body.fetch("lease")).fetch("sub"), "starting") }
    submit(token)
    assert_response :ok
    id = response.parsed_body.fetch("sandbox_id")
    assert_equal "starting", response.parsed_body.fetch("status")
    lease = CompactJws.verify(@provider.requests.pop(true).body.fetch("lease"), @runtime_key)
    secret = BrokerSettings.current.workspace_token(session, id)
    assert_equal({"session_id" => session, "id" => id, "resume_from" => nil, "project" => "example",
      "compartment" => "lab", "token_sha256" => Digest::SHA256.hexdigest(secret)}, lease.fetch("workspace"))
    refute_includes response.body, secret
    refute_includes SandboxLease.sole.attributes.to_json, secret
    submit(workspace_launch(session, id))
    assert_error 409, "operation_conflict"
    submit(workspace_launch(session))
    assert_error 409, "operation_conflict"
    @provider.replies << ->(_) { reply(id, "running") }
    lifecycle(id, "suspend", session)
    assert_response :ok
    req = @provider.requests.pop(true)
    assert_equal "/v1/sandboxes/#{id}/suspend", req.path
    grant = CompactJws.verify(req.body.fetch("lease"), @runtime_key, type: "ap-suspend+jwt")
    assert_equal ["lab-runtime", id], grant.values_at("aud", "sub")
    assert_operator grant["exp"] - grant["iat"], :<=, 60
    submit(workspace_launch(session, id))
    assert_error 409, "operation_conflict"

    @provider.replies << ->(_) { reply(id, "suspended") }
    get "/v1/sandboxes/#{id}", headers: headers
    assert_response :ok
    @provider.requests.pop(true)
    assert_equal [id], SandboxLease.active_at(Time.now.to_i).pluck(:sandbox_id)
    submit(workspace_launch(SecureRandom.hex(16), id))
    assert_error 403, "launch_not_authorized"
    @env["BROKER_RUNTIME_ID"] = "another"
    configure
    submit(workspace_launch(session, id))
    assert_error 403, "launch_not_authorized"
    @env["BROKER_RUNTIME_ID"] = "lab-runtime"
    configure
    submit(workspace_launch(session, id))
    assert_response :ok
    wake = CompactJws.verify(@provider.requests.pop(true).body.fetch("lease"), @runtime_key)
    refute_equal id, wake.fetch("sub")
    assert_equal [id, session, id], wake["workspace"].values_at("id", "session_id", "resume_from")
    refute_equal lease["workspace"]["token_sha256"], wake["workspace"]["token_sha256"]
    lifecycle(id, "archive", session)
    assert_error 409, "operation_conflict"
    submit(launch)
    assert_error 409, "capacity_exhausted"
    submit(token)
    assert_response :ok
    assert_equal "suspended", response.parsed_body.fetch("status")
    assert @provider.requests.empty?
  end

  test "positive placement evidence arriving at expiry survives a later missing response" do
    freeze_time do
      @provider.replies << lambda do |req|
        travel 301.seconds
        reply(payload(req.body.fetch("lease")).fetch("sub"), "running")
      end
      submit(workspace_launch(SecureRandom.hex(16)))
      assert_response :ok
      lease = SandboxLease.sole
      assert_equal "expired", lease.status
      assert_not_nil lease.confirmed_at
      @provider.replies << ->(_) { ["404 Not Found", ""] }
      get "/v1/sandboxes/#{lease.sandbox_id}", headers: headers
      assert_error 502, "provisioner_unconfirmed"
      assert_nil lease.reload.absent_at
    end
  end

  test "an expired undelivered wake is retired only after the pinned service confirms absence" do
    freeze_time do
      session = SecureRandom.hex(16)
      submit(workspace_launch(session))
      id = response.parsed_body.fetch("sandbox_id")
      @provider.replies << ->(_) { reply(id, "suspended") }
      lifecycle(id, "suspend", session)
      assert_response :ok
      interrupted = workspace_launch(session, id)
      @provider.replies << ->(_) { [nil, nil] }
      submit(interrupted)
      assert_error 502, "provisioner_unconfirmed"
      missing = SandboxLease.find_by!(resume_from: id)
      @provider.replies << ->(_) { ["404 Not Found", JSON.generate(error: "unknown_sandbox")] }
      get "/v1/sandboxes/#{missing.sandbox_id}", headers: headers
      assert_error 502, "provisioner_unconfirmed"
      assert_nil missing.reload.absent_at

      travel 301.seconds
      @provider.replies << ->(_) { ["503 Unavailable", ""] }
      submit(workspace_launch(session, id))
      assert_error 502, "provisioner_unconfirmed"
      assert_nil missing.reload.absent_at
      @provider.replies << lambda do |req|
        assert_equal ["GET", "/v1/sandboxes/#{missing.sandbox_id}"], [req.method, req.path]
        ["404 Not Found", JSON.generate(error: "unknown_sandbox")]
      end
      submit(workspace_launch(session, id))
      assert_response :ok
      refute_equal missing.sandbox_id, response.parsed_body.fetch("sandbox_id")
      assert_not_nil missing.reload.absent_at
      submit(interrupted)
      assert_response :ok
      assert_equal "expired", response.parsed_body.fetch("status")
    end
  end

  test "a stopped ready workspace remains the recovery point after a failed wake" do
    session = SecureRandom.hex(16)
    submit(workspace_launch(session))
    id = response.parsed_body.fetch("sandbox_id")
    result = {sandbox_id: id, status: "exited", exit_code: 125, stdout: "", stderr: "supervisor lost"}
    @provider.replies << ->(_) { ["200 OK", JSON.generate(result)] }
    get "/v1/sandboxes/#{id}", headers: headers
    assert_error 502, "provisioner_unconfirmed"
    @provider.replies << ->(_) { ["200 OK", JSON.generate(result.merge(workspace_ready: true))] }
    get "/v1/sandboxes/#{id}", headers: headers
    assert_response :ok
    refute response.parsed_body.key?("workspace_ready")
    @provider.replies << lambda do |req|
      failed = payload(req.body.fetch("lease")).fetch("sub")
      ["200 OK", JSON.generate(sandbox_id: failed, status: "exited", workspace_ready: false)]
    end
    submit(workspace_launch(session, id))
    assert_response :ok
    failed = response.parsed_body.fetch("sandbox_id")
    travel 301.seconds
    submit(workspace_launch(session, failed))
    assert_error 409, "operation_conflict"
    submit(workspace_launch(session, id))
    assert_response :ok
    assert_equal "running", response.parsed_body.fetch("status")
  end

  test "separate cleanup authority can archive a stopped workspace without another lease" do
    session = SecureRandom.hex(16)
    submit(workspace_launch(session))
    id = response.parsed_body.fetch("sandbox_id")
    @provider.replies << lambda do |_|
      ["200 OK", JSON.generate(sandbox_id: id, status: "exited", workspace_ready: true,
        exit_code: 125, stdout: "", stderr: "compute lease expired")]
    end
    get "/v1/sandboxes/#{id}", headers: headers
    assert_response :ok
    @provider.replies << ->(_) { reply(id, "archived") }
    lifecycle(id, "archive", session)
    assert_response :ok
    assert_equal "archived", SandboxLease.sole.status
    submit(workspace_launch(session, id))
    assert_error 409, "operation_conflict"
  end

  test "an expired wake that reached the runtime still owns its disk" do
    freeze_time do
      session = SecureRandom.hex(16)
      submit(workspace_launch(session))
      id = response.parsed_body.fetch("sandbox_id")
      @provider.replies << ->(_) { reply(id, "suspended") }
      lifecycle(id, "suspend", session)
      submit(workspace_launch(session, id))
      next_id = response.parsed_body.fetch("sandbox_id")
      travel 301.seconds
      @provider.replies << ->(_) { ["404 Not Found", ""] }
      lifecycle(id, "archive", session)
      assert_error 502, "provisioner_unconfirmed"
      @provider.replies << ->(_) { reply(next_id, "suspended") }
      lifecycle(id, "archive", session)
      assert_error 409, "operation_conflict"
      assert_equal "suspended", SandboxLease.find_by!(sandbox_id: next_id).status
      submit(workspace_launch(session, next_id))
      assert_response :ok
    end
  end

  test "an ambiguous archive cannot race a wake and a fresh grant can retry it" do
    session = SecureRandom.hex(16)
    submit(workspace_launch(session))
    id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    lifecycle(id, "archive", session)
    assert_error 409, "operation_conflict"
    @provider.replies << ->(_) { reply(id, "suspended") }
    lifecycle(id, "suspend", session)
    assert_response :ok
    @provider.requests.pop(true)
    @provider.replies << ->(_) { [nil, nil] }
    lifecycle(id, "archive", session)
    assert_error 502, "provisioner_unconfirmed"
    grant = @provider.requests.pop(true).body.fetch("lease")
    assert_equal id, CompactJws.verify(grant, @runtime_key, type: "ap-archive+jwt").fetch("sub")
    submit(workspace_launch(session, id))
    assert_error 409, "operation_conflict"
    @provider.replies << ->(_) { reply(id, "archived") }
    lifecycle(id, "archive", session)
    assert_response :ok
    @provider.requests.pop(true)
    assert_equal "archived", SandboxLease.sole.status
    submit(workspace_launch(session, id))
    assert_error 409, "operation_conflict"
    assert @provider.requests.empty?
  end

  test "Dispatcher cannot substitute workspace credentials, lifecycle verbs, owners or targets" do
    session = SecureRandom.hex(16)
    token = workspace_launch(session)
    claims = payload(token)
    %w[token_sha256 compartment id].each do |field|
      changed = claims.merge("workspace" => claims.fetch("workspace").merge(field => "untrusted"))
      submit(CompactJws.sign(changed, @operator))
      assert_error 403, "launch_not_authorized"
    end
    submit(CompactJws.sign(claims.merge("command" => "true"), @operator))
    assert_error 403, "launch_not_authorized"
    submit(token)
    id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    lifecycle(id, "archive", session, type: "ap-suspend+jwt")
    assert_error 403, "launch_not_authorized"
    lifecycle(id, "suspend", SecureRandom.hex(16))
    assert_error 403, "launch_not_authorized"
    [{"sub" => SecureRandom.hex(16)}, {"aud" => "other"}, {"exp" => Time.now.to_i + 90},
      {"compartment" => "other"}, {"iat" => Time.now.to_i + 6}, {"extra" => true}].each do |override|
      lifecycle(id, "suspend", session, overrides: override)
      assert_error 403, "launch_not_authorized"
    end
    assert @provider.requests.empty?
  end

  private

  def workspace_launch(session, previous = nil)
    claims = payload(launch).except("command").merge("workspace" => {"session_id" => session, "resume_from" => previous})
    CompactJws.sign(claims, @operator)
  end

  def reply(id, state)
    ["200 OK", JSON.generate(sandbox_id: id, status: state)]
  end

  def lifecycle(id, action, session, type: "ap-#{action}+jwt", overrides: {})
    claims = payload(launch).slice("aud", "project", "compartment", "repository", "policy_revision", "iat")
      .merge("exp" => Time.now.to_i + 30, "session_id" => session, "sub" => id).merge(overrides)
    token = CompactJws.sign(claims, @operator, type: type)
    post "/v1/sandboxes/#{id}/#{action}", params: JSON.generate(launch: token), headers: headers
  end

  def configure
    Rails.application.config.x.broker.settings = BrokerSettings.new(@env)
  end

  def launch(overrides = {}, key: @operator)
    now = Time.now.to_i
    sign_payload(JSON.generate({
      "aud" => "lab-broker", "jti" => SecureRandom.hex(16), "project" => "example", "compartment" => "lab",
      "policy_revision" => "revision-1", "iat" => now, "exp" => now + 120,
      "repository" => "git/git", "command" => "printf 'hello\\n'", "cpus" => 1, "memory_mib" => 512, "lease_seconds" => 300
    }.merge(overrides)), key: key)
  end

  def sign_payload(payload, key: @operator)
    content = ['{"alg":"EdDSA","typ":"JWT"}', payload].map { |value| Base64.urlsafe_encode64(value, padding: false) }.join(".")
    "#{content}.#{Base64.urlsafe_encode64(key.sign(nil, content), padding: false)}"
  end

  def submit(token, authorization: @env.fetch("BROKER_DISPATCHER_TOKEN"), extra: {})
    post "/v1/sandboxes", params: JSON.generate({"launch" => token}.merge(extra)), headers: headers(authorization)
  end

  def headers(authorization = @env.fetch("BROKER_DISPATCHER_TOKEN"))
    {"Authorization" => "Bearer #{authorization}", "Content-Type" => "application/json"}
  end

  def payload(token) = decode_json(token.split(".").fetch(1))
  def decode_json(segment) = JSON.parse(Base64.urlsafe_decode64(segment))

  def assert_error(status, error)
    assert_response status
    assert_equal({"error" => error}, response.parsed_body)
  end
end
