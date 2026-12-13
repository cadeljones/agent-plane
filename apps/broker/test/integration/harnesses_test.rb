require "rake"
require_relative "../support/placements_test"

class HarnessesTest < PlacementsTest
  setup do
    @host = Tempfile.create("host-key")
    @host_key = SecureRandom.hex(32)
    @host.write(@host_key)
    @host.flush
    @env.merge!("BROKER_HOST_KEY_FILE" => @host.path, "BROKER_PI_MODEL" => "local/model",
      "BROKER_CLAUDE_MODEL" => "claude-test", "BROKER_MAX_MEMORY_MIB" => "2048")
    @session_id = SecureRandom.hex(16)
    configure
  end

  teardown do
    @host.close
    File.unlink(@host.path)
  end

  test "separate encrypted identity, exact retry, confirmed suspension and fresh pane access" do
    token = hosted
    @provider.replies << ->(_) { [nil, nil] }
    place(token)
    assert_error 502, "provisioner_unconfirmed"
    original = @provider.requests.pop(true)
    assert_equal "/v1/harnesses", original.path
    lease = HarnessLease.sole
    assert_equal "reserved", lease.status
    assert_not_includes lease.signed_lease, lease.token(BrokerSettings.current, "model")
    grant = CompactJws.verify(original.body.fetch("lease"), @runtime_key, type: "ap-harness+jwt")
    assert_equal %w[aud compartment cpus exp harness iat interface jti memory_mib model_id project sandbox_id sealed session_id sub],
      grant.keys.sort
    assert_nil grant["sandbox_id"]
    assert_equal ["lab-runtime", lease.harness_id, @session_id, "pi", "rpc", "local/model", 1, 1536],
      grant.values_at("aud", "sub", "session_id", "harness", "interface", "model_id", "cpus", "memory_mib")
    secrets = decrypt(grant)
    assert_equal %w[generation model_token pane_token], secrets.keys.sort
    assert_equal 1, secrets.fetch("generation")
    assert_raises(OpenSSL::Cipher::CipherError) { decrypt(grant.merge("sub" => SecureRandom.hex(16))) }
    provider_status("running")
    place(token)
    assert_response :ok
    assert_equal original.body, @provider.requests.pop(true).body
    assert_nil lease.reload.signed_lease
    assert_equal secrets.fetch("pane_token"), response.parsed_body.fetch("pane_token")
    refute_includes response.body, secrets.fetch("model_token")
    place(token)
    assert_response :ok
    assert @provider.requests.empty?
    submit(launch({"memory_mib" => 1024}))
    assert_error 409, "capacity_exhausted"
    place(hosted("resume_from" => lease.harness_id))
    assert_error 409, "operation_conflict"

    provider_status("running")
    stop(lease)
    assert_response :ok
    assert_equal({"status" => "stopping", "harness_id" => lease.harness_id}, response.parsed_body)
    stop_grant = @provider.requests.pop(true)
    assert_equal "/v1/harnesses/#{lease.harness_id}/suspend", stop_grant.path
    assert_equal lease.harness_id, CompactJws.verify(stop_grant.body.fetch("lease"), @runtime_key, type: "ap-harness-suspend+jwt")["sub"]
    provider_status("suspended")
    get "/v1/harnesses/#{lease.harness_id}", headers: headers
    assert_response :ok
    assert_equal "suspended", response.parsed_body.fetch("status")
    @provider.requests.pop(true)
    @env["BROKER_MAX_MEMORY_MIB"] = "4096"
    configure
    place(hosted("resume_from" => lease.harness_id))
    assert_error 409, "operation_conflict"
    assert_equal 1, HarnessLease.count
    assert @provider.requests.empty?
    travel 301.seconds
    provider_status("running")
    place(hosted("resume_from" => lease.harness_id, "interface" => "tui"))
    assert_response :ok
    refute_equal secrets.fetch("pane_token"), response.parsed_body.fetch("pane_token")
    second = @provider.requests.pop(true).body.fetch("lease")
    assert_equal 2, decrypt(CompactJws.verify(second, @runtime_key, type: "ap-harness+jwt")).fetch("generation")
    assert_empty SandboxLease.all
  end

  test "a session may use only its own running sandbox on the configured host" do
    submit(workspace_launch(@session_id))
    id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    place(hosted("session_id" => SecureRandom.hex(16), "sandbox_id" => id))
    assert_error 403, "launch_not_authorized"
    place(hosted("sandbox_id" => SecureRandom.hex(16)))
    assert_error 403, "launch_not_authorized"
    assert @provider.requests.empty?
    provider_status("starting")
    place(hosted("sandbox_id" => id, "harness" => "claude", "interface" => "stream-json", "model_id" => "claude-test"))
    assert_response :ok
    refute response.parsed_body.key?("pane_token")
    grant = CompactJws.verify(@provider.requests.pop(true).body.fetch("lease"), @runtime_key, type: "ap-harness+jwt")
    secrets = decrypt(grant)
    assert_equal BrokerSettings.current.workspace_token(@session_id, id), secrets.fetch("workspace_token")
    assert_equal 5, secrets.except("generation").values.uniq.size
    refute_includes response.body, secrets.fetch("tool_token")
    assert_equal 1, SandboxLease.count
  end

  test "a wake authorizes the live harness and a later harness receives only the new placement credential" do
    @env.merge!("BROKER_MAX_MEMORY_MIB" => "4096", "BROKER_MAX_CPUS" => "4")
    configure
    submit(workspace_launch(@session_id))
    id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    provider_status("starting")
    place(hosted("sandbox_id" => id, "lease_seconds" => 60))
    first = payload(@provider.requests.pop(true).body.fetch("lease"))
    original = decrypt(first)
    @provider.replies << ->(_) { reply(id, "suspended") }
    lifecycle(id, "suspend", @session_id)
    assert_response :ok
    @provider.requests.pop(true)
    provider_status("starting")
    submit(workspace_launch(@session_id, id))
    assert_error 409, "operation_conflict"
    assert_equal "GET", @provider.requests.pop(true).method
    assert_equal 1, SandboxLease.count
    provider_status("running")
    submit(workspace_launch(@session_id, id))
    assert_response :ok
    assert_equal "GET", @provider.requests.pop(true).method
    wake = payload(@provider.requests.pop(true).body.fetch("lease"))
    mac = OpenSSL::HMAC.digest("SHA512", original.fetch("handoff_key"), "ap-workspace-v1:#{wake.fetch('sub')}")
    credential = Base64.urlsafe_encode64(mac, padding: false)
    assert_equal Digest::SHA256.hexdigest(credential), wake.dig("workspace", "token_sha256")
    refute_equal original.fetch("workspace_token"), credential
    refute_includes JSON.generate(wake), credential
    travel 61.seconds
    provider_status("running")
    place(hosted("sandbox_id" => wake.fetch("sub"), "resume_from" => first.fetch("sub")))
    assert_response :ok
    replacement = decrypt(payload(@provider.requests.pop(true).body.fetch("lease")))
    assert_equal credential, replacement.fetch("workspace_token")
    refute_equal original.fetch("handoff_key"), replacement.fetch("handoff_key")
  end

  test "rejects oversized or malformed placement replies without exposing them" do
    token = hosted
    [200, 500].each do |code|
      @provider.replies << ->(_) { ["#{code} Test", "untrusted" * 3000] }
      place(token)
      assert_error 502, "provisioner_unconfirmed"
      assert_equal "identity", @provider.requests.pop(true).headers["accept-encoding"]
      assert_equal "reserved", HarnessLease.sole.status
    end
  end

  test "hosted scope limits are enforced before signing" do
    %w[BROKER_PROJECT BROKER_COMPARTMENT].each do |name|
      assert_raises(ArgumentError) { BrokerSettings.new(@env.merge(name => "x" * 257)) }
      assert_raises(ArgumentError) { BrokerSettings.new(@env.merge(name => "\u00a0")) }
      assert BrokerSettings.new(@env.merge(name => "x" * 256))
    end
  end

  test "contradictory starting evidence cannot refresh a running pane token" do
    provider_status("running")
    place(hosted)
    assert_response :ok
    lease = HarnessLease.sole
    provider_status("starting")
    get "/v1/harnesses/#{lease.harness_id}", headers: headers
    assert_error 502, "provisioner_unconfirmed"
    assert_equal "running", lease.reload.status
    provider_status("running")
    get "/v1/harnesses/#{lease.harness_id}", headers: headers
    assert_response :ok
    assert response.parsed_body.key?("pane_token")
  end

  test "TLS placement requests offer only the bounded HTTP protocol" do
    server = TCPServer.new("127.0.0.1", 0)
    @env["BROKER_PROVISIONER_URL"] = "https://127.0.0.1:#{server.local_address.ip_port}"
    configure
    tls = OpenSSL::SSL::SSLContext.new
    tls.key = key = OpenSSL::PKey::RSA.generate(2048)
    cert = OpenSSL::X509::Certificate.new
    cert.version = 2
    cert.serial = 1
    cert.subject = cert.issuer = OpenSSL::X509::Name.parse("/CN=localhost")
    cert.public_key = key.public_key
    cert.not_before = Time.now - 60
    cert.not_after = Time.now + 60
    cert.sign(key, OpenSSL::Digest.new("SHA256"))
    tls.cert = cert
    offered = Queue.new
    tls.alpn_select_cb = ->(protocols) { offered << protocols; "http/1.1" }
    peer = Thread.new do
      OpenSSL::SSL::SSLServer.new(server, tls).accept.close
    rescue OpenSSL::SSL::SSLError
      nil
    end
    place(hosted)
    assert_error 502, "provisioner_unconfirmed"
    assert_equal ["http/1.1"], offered.pop(timeout: 3)
  ensure
    server&.close
    peer&.kill
    peer&.join
  end

  test "the expiration task removes sealed bootstrap material without releasing the operation ID" do
    token = hosted
    @provider.replies << ->(_) { [nil, nil] }
    place(token)
    assert_error 502, "provisioner_unconfirmed"
    lease = HarnessLease.sole
    assert_not_nil lease.signed_lease
    travel 301.seconds
    Rails.application.load_tasks unless Rake::Task.task_defined?("broker:expire_leases")
    capture_io { Rake::Task["broker:expire_leases"].execute }
    assert_nil lease.reload.signed_lease
    place(token)
    assert_response :ok
    assert_equal({"harness_id" => lease.harness_id, "status" => "expired"}, response.parsed_body)
    assert_equal 1, @provider.requests.size
  end

  test "refuses unauthorized routes, signatures and stale lifecycle authority" do
    post "/v1/harnesses", params: {launch: hosted}, as: :json
    assert_error 401, "unauthorized"
    [launch, hosted("compartment" => "other"), hosted("model_id" => "unapproved"), hosted("lease_seconds" => 3601),
      hosted("harness" => "other"), hosted("interface" => "stream-json"), hosted("extra" => true),
      hosted("resume_from" => SecureRandom.hex(16)), hosted("exp" => Time.now.to_i - 1)].each do |token|
      place(token)
      assert_error 403, "launch_not_authorized"
    end
    assert @provider.requests.empty?
    provider_status("running")
    place(hosted)
    assert_response :ok
    lease = HarnessLease.sole
    stop(lease, "session_id" => SecureRandom.hex(16))
    assert_error 403, "launch_not_authorized"
    stop(lease, "exp" => Time.now.to_i + 70)
    assert_error 403, "launch_not_authorized"
    travel 301.seconds
    get "/v1/harnesses/#{lease.harness_id}", headers: headers
    assert_response :ok
    assert_equal({"status" => "expired", "harness_id" => lease.harness_id}, response.parsed_body)
  end

  private

  def bindings
    payload(launch).slice("aud", "project", "compartment", "policy_revision", "repository", "iat", "exp")
      .merge("session_id" => @session_id)
  end

  def hosted(overrides = {})
    claims = bindings.merge("jti" => SecureRandom.hex(16), "harness" => "pi", "interface" => "rpc",
      "model_id" => "local/model", "lease_seconds" => 300, "resume_from" => nil, "sandbox_id" => nil)
    CompactJws.sign(claims.merge(overrides), @operator, type: "ap-host+jwt")
  end

  def place(token)
    post "/v1/harnesses", params: JSON.generate(launch: token), headers: headers
  end

  def stop(lease, overrides = {})
    claims = bindings.merge("sub" => lease.harness_id, "exp" => Time.now.to_i + 30).merge(overrides)
    token = CompactJws.sign(claims, @operator, type: "ap-host-suspend+jwt")
    post "/v1/harnesses/#{lease.harness_id}/suspend", params: JSON.generate(launch: token), headers: headers
  end

  def provider_status(status)
    @provider.replies << lambda do |request|
      id = request.body ? payload(request.body.fetch("lease")).fetch("sub") : request.path.split("/").last
      ["200 OK", JSON.generate(harness_id: id, status: status)]
    end
  end

  def decrypt(grant)
    bytes = Base64.urlsafe_decode64(grant.fetch("sealed"))
    cipher = OpenSSL::Cipher.new("aes-256-gcm").decrypt
    cipher.key = [@host_key].pack("H*")
    cipher.iv = bytes.byteslice(0, 12)
    cipher.auth_tag = bytes.byteslice(-16, 16)
    cipher.auth_data = "ap-harness-v1:#{grant.fetch('aud')}:#{grant.fetch('sub')}"
    JSON.parse(cipher.update(bytes.byteslice(12...-16)) + cipher.final)
  end
end
