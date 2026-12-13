require "test_helper"
require_relative "../support/runtime_socket_fixture"

class SandboxesApiTest < ActionDispatch::IntegrationTest
  include SignedLeaseFixture
  include RuntimeSocketFixture

  self.use_transactional_tests = false

  setup do
    SandboxOperation.delete_all
    start_runtime_fixture
    @lease = sign(claims)
  end

  teardown do
    stop_runtime_fixture
  end

  test "forwards an unchanged lease and authenticated status request, without forwarding a replay" do
    running = {sandbox_id: SANDBOX_ID, status: "running"}
    exited = {sandbox_id: SANDBOX_ID, status: "exited", exit_code: 7, stdout: "hello\n", stderr: "failure\n"}
    serve([200, running], [200, exited])

    submit
    assert_response :ok
    assert_equal running, response.parsed_body.symbolize_keys
    assert_equal "no-store", response.headers["Cache-Control"]
    original_response = response.body

    ActiveRecord::Base.connection_handler.clear_all_connections!
    submit
    assert_response :ok
    assert_equal original_response, response.body

    get "/v1/sandboxes/#{SANDBOX_ID}", headers: broker_headers
    assert_response :ok
    assert_equal exited, response.parsed_body.symbolize_keys
    assert_equal ["POST /v1/sandboxes HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", JSON.generate(lease: @lease)], received_request
    assert_equal ["GET /v1/sandboxes/#{SANDBOX_ID} HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", ""], received_request
    assert_equal 1, SandboxOperation.count
  end

  test "forwards a scoped snapshot build unchanged and fences changed replays" do
    scope = {"project" => "owner/repo", "compartment" => "lab"}
    build = claims.except("command").merge("snapshot" => scope.merge("build" => true))
    token = sign(build)
    post "/v1/sandboxes", params: JSON.generate(lease: token), headers: broker_headers(RUNTIME_TOKEN)
    assert_response :unauthorized
    submit(sign(build, key: OpenSSL::PKey.generate_key("ED25519")))
    assert_response :forbidden
    submit(sign(build.merge("command" => nil)))
    assert_response :forbidden
    assert_empty SandboxOperation.all
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)

    running = {sandbox_id: SANDBOX_ID, status: "running"}
    exited = running.merge(status: "exited", exit_code: 0, stdout: "setup output", stderr: "")
    serve([200, running], [200, exited])
    submit(token)
    assert_response :ok
    assert_equal running.stringify_keys, response.parsed_body
    assert_equal ["POST /v1/sandboxes HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", JSON.generate(lease: token)], received_request

    ActiveRecord::Base.connection_handler.clear_all_connections!
    submit(token)
    assert_response :ok
    assert_equal running.stringify_keys, response.parsed_body
    submit(sign(build.merge("snapshot" => scope.merge("project" => "other", "build" => true))))
    assert_response :conflict
    submit(sign(build.merge("command" => "true", "snapshot" => scope.merge("build" => false))))
    assert_response :conflict
    get "/v1/sandboxes/#{SANDBOX_ID}", headers: broker_headers
    assert_response :ok
    assert_equal exited.stringify_keys, response.parsed_body
    assert_equal ["GET /v1/sandboxes/#{SANDBOX_ID} HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", ""], received_request
    assert_equal 1, SandboxOperation.count
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)
  end

  test "checks workspace placement and binds each lifecycle grant to its action, runtime and placement" do
    binding = {"id" => SANDBOX_ID, "session_id" => "a" * 32, "project" => "owner/repo",
      "compartment" => "personal", "token_sha256" => "e" * 64, "resume_from" => nil}
    workspace = claims.except("command").merge("workspace" => binding)
    [binding.except("project"), binding.merge("token_sha256" => ""), binding.merge("id" => "f" * 32),
      binding.merge("resume_from" => SANDBOX_ID)].each do |invalid|
      submit(sign(workspace.merge("workspace" => invalid)))
      assert_response :forbidden
    end
    submit(sign(workspace.merge("command" => "echo invalid")))
    assert_response :forbidden
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)

    serve(*%w[starting suspended archived].map { |state| [200, {sandbox_id: SANDBOX_ID, status: state}] })
    launch = sign(workspace)
    submit(launch)
    assert_response :ok
    assert_equal "starting", response.parsed_body.fetch("status")
    assert_equal JSON.generate(lease: launch), received_request.last

    base = "/v1/sandboxes/#{SANDBOX_ID}"
    grant = claims.slice("sub", "iat", "aud").merge("exp" => Time.now.to_i + 30)
    header = {alg: "EdDSA", typ: "ap-suspend+jwt"}
    [launch, sign(grant), sign(grant.merge("aud" => "other"), header: header),
      sign(grant.merge("sub" => "9" * 32), header: header)].each do |lease|
      post "#{base}/suspend", params: JSON.generate(lease: lease), headers: broker_headers
      assert_response :forbidden
    end
    post "#{base}/archive", params: JSON.generate(lease: sign(grant, header: header)), headers: broker_headers
    assert_response :forbidden

    %w[suspend archive].each do |action|
      body = JSON.generate(lease: sign(grant, header: {alg: "EdDSA", typ: "ap-#{action}+jwt"}))
      post "#{base}/#{action}", params: body, headers: broker_headers
      assert_response :ok
      assert_equal ["POST #{base}/#{action} HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", body], received_request
    end
  end

  test "refuses invalid authorization, request envelopes, and leases before contacting the socket" do
    post "/v1/sandboxes", params: '{malformed', headers: broker_headers(RUNTIME_TOKEN)
    assert_response :unauthorized
    get "/v1/sandboxes/#{SANDBOX_ID}"
    assert_response :unauthorized
    post "/v1/sandboxes", params: JSON.generate(lease: @lease), headers: {"Authorization" => "Bearer #{BROKER_TOKEN}"}
    assert_response :unsupported_media_type
    ['{malformed', JSON.generate(lease: @lease, url: "http://example.invalid"), '{"lease":"one","lease":"two"}'].each do |body|
      post "/v1/sandboxes", params: body, headers: broker_headers
      assert_response :bad_request
    end
    submit(sign(claims.merge("aud" => "other-host")))
    assert_response :forbidden
    assert_equal 0, SandboxOperation.count
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)
  end

  test "cancel requires a broker bearer, a signed target and a successful placement on the pinned runtime" do
    now = Time.now.to_i
    grant = claims(now).slice("aud", "sub").merge("iat" => now - 1, "exp" => now + 59)
    token = cancel_grant(grant)
    submit_cancel(token, headers: broker_headers(RUNTIME_TOKEN))
    assert_response :unauthorized
    assert_equal "Bearer", response.headers["WWW-Authenticate"]
    submit_cancel(token)
    assert_response :not_found
    assert_empty SandboxOperation.all

    placement = SandboxOperation.create!(sandbox_id: SANDBOX_ID, operation_id: OPERATION_ID, runtime_id: RUNTIME_ID,
      lease_digest: Digest::SHA256.hexdigest(@lease))
    [nil, 409].each do |status|
      placement.update!(response_status: status)
      submit_cancel(token)
      assert_response :not_found
    end
    placement.update!(runtime_id: "other-host", response_status: 200)
    submit_cancel(token)
    assert_response :service_unavailable
    placement.update!(runtime_id: RUNTIME_ID)

    invalid_claims = [grant.merge("aud" => "other-host"), grant.merge("sub" => "9" * 32), grant.merge("iat" => now.to_f),
      grant.merge("exp" => now + 60), grant.merge("iat" => now - 60, "exp" => now), grant.merge("iat" => now + 30),
      grant.merge("session_id" => nil), grant.except("iat")]
    invalid_tokens = invalid_claims.map { |invalid| cancel_grant(invalid) } + [
      sign(grant, header: {alg: "EdDSA", typ: "ap-suspend+jwt"}),
      cancel_grant(grant, key: OpenSSL::PKey.generate_key("ED25519")), cancel_grant("/* comment */#{JSON.generate(grant)}"), nil
    ]
    invalid_tokens.each do |invalid|
      submit_cancel(invalid)
      assert_response :forbidden
    end
    post "/v1/sandboxes/#{SANDBOX_ID}/cancel", params: JSON.generate(lease: token, extra: true), headers: broker_headers
    assert_response :bad_request
    post "/v1/sandboxes/#{SANDBOX_ID}/cancel?extra=true", params: JSON.generate(lease: token), headers: broker_headers
    assert_response :bad_request
    post "/v1/sandboxes/#{SANDBOX_ID}/cancel", params: "/* comment */#{JSON.generate(lease: token)}", headers: broker_headers
    assert_response :bad_request
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)
    assert_equal 1, SandboxOperation.count
  end

  test "cancel forwards the original grant and returns only the runtime receipt, while GET retains output" do
    running = {sandbox_id: SANDBOX_ID, status: "running"}
    exited = running.merge(status: "exited")
    completion = exited.merge(exit_code: 17, stdout: "out", stderr: "err")
    serve([200, running], [200, running], [200, exited], [200, completion])
    submit
    assert_response :ok
    original_placement = SandboxOperation.sole.attributes
    assert_equal "POST /v1/sandboxes HTTP/1.1", received_request.first
    token = cancel_grant
    [running, exited].each do |receipt|
      submit_cancel(token)
      assert_response :ok
      assert_equal receipt.stringify_keys, response.parsed_body
      assert_equal ["POST /v1/sandboxes/#{SANDBOX_ID}/cancel HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", JSON.generate(lease: token)], received_request
    end
    get "/v1/sandboxes/#{SANDBOX_ID}", headers: broker_headers
    assert_response :ok
    assert_equal completion.stringify_keys, response.parsed_body
    assert_equal "GET /v1/sandboxes/#{SANDBOX_ID} HTTP/1.1", received_request.first
    assert_equal original_placement, SandboxOperation.sole.attributes
  end

  test "cancel rejects non-200 or malformed runtime receipts" do
    receipt = {sandbox_id: SANDBOX_ID, status: "exited"}
    invalid = [receipt.merge(sandbox_id: "9" * 32), receipt.merge(status: "starting"), receipt.merge(status: "expired"),
      receipt.merge(exit_code: 17), receipt.except(:status), %({"sandbox_id":"#{SANDBOX_ID}","status":"running","status":"exited"}),
      "/* comment */#{JSON.generate(receipt)}"]
    replies = [[201, receipt]] + invalid.map { |body| [200, body] }
    serve([200, receipt], *replies)
    submit
    assert_response :ok
    received_request
    token = cancel_grant
    replies.size.times do
      submit_cancel(token)
      assert_response :bad_gateway
      assert_equal({"error" => "invalid_runtime_response"}, response.parsed_body)
      assert_equal "POST /v1/sandboxes/#{SANDBOX_ID}/cancel HTTP/1.1", received_request.first
    end
    assert_equal 1, SandboxOperation.count
  end

  test "cancel rejects a runtime receipt encoded as UTF-16LE" do
    receipt = {sandbox_id: SANDBOX_ID, status: "running"}
    utf16_reply = ->(client) do
      body = JSON.generate(receipt).encode(Encoding::UTF_16LE)
      client.write("HTTP/1.1 200 Response\r\nContent-Type: application/json; charset=utf-16le\r\nContent-Length: #{body.bytesize}\r\nConnection: close\r\n\r\n", body.b)
    end
    serve([200, receipt], utf16_reply)
    submit
    assert_response :ok
    received_request

    submit_cancel(cancel_grant)
    assert_response :bad_gateway
    assert_equal({"error" => "invalid_runtime_response"}, response.parsed_body)
    assert_equal "POST /v1/sandboxes/#{SANDBOX_ID}/cancel HTTP/1.1", received_request.first
  end

  test "does not forward a lease that expires while claiming dispatch" do
    freeze_time
    now = Time.now.to_i
    lease = sign(claims(now).merge("exp" => now + 1))
    expire_lease = ->(*, payload) do
      travel_to(Time.at(now + 1)) if payload[:name] == "SandboxOperation Update All"
    end

    ActiveSupport::Notifications.subscribed(expire_lease, "sql.active_record") { submit(lease) }

    assert_response :forbidden
    assert_equal({"error" => "invalid_lease"}, response.parsed_body)
    assert_nil SandboxOperation.find_by!(operation_id: OPERATION_ID).dispatch_deadline
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)
  end

  test "does not route unrecorded IDs, invalid paths or a sandbox recorded on a different runtime" do
    get "/v1/sandboxes/#{SANDBOX_ID}", headers: broker_headers
    assert_response :not_found
    get "/v1/sandboxes/#{SANDBOX_ID}.json", headers: broker_headers
    assert_response :not_found

    SandboxOperation.create!(sandbox_id: SANDBOX_ID, operation_id: OPERATION_ID, runtime_id: "other-host", lease_digest: "unused")
    get "/v1/sandboxes/#{SANDBOX_ID}", headers: broker_headers
    assert_response :service_unavailable
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)
  end

  test "forwards runtime errors and never reuses either operation or sandbox ID for changed claims" do
    runtime_error = {error: "capacity_exhausted"}
    serve([429, runtime_error], [429, runtime_error], [404, {error: "missing"}])
    submit
    assert_response :too_many_requests
    assert_equal runtime_error, response.parsed_body.symbolize_keys
    submit
    assert_response :too_many_requests
    assert_equal runtime_error, response.parsed_body.symbolize_keys

    submit(sign(claims.merge("sub" => "3" * 32)))
    assert_response :conflict
    submit(sign(claims.merge("jti" => "4" * 32)))
    assert_response :conflict

    get "/v1/sandboxes/#{SANDBOX_ID}", headers: broker_headers
    assert_response :not_found
    assert_equal({"error" => "missing"}, response.parsed_body)
    assert_equal "POST /v1/sandboxes HTTP/1.1", received_request.first
    assert_equal "POST /v1/sandboxes HTTP/1.1", received_request.first
    assert_equal "GET /v1/sandboxes/#{SANDBOX_ID} HTTP/1.1", received_request.first
  end

  test "resends only the same signed operation after a dropped reply" do
    serve(nil, [200, {sandbox_id: SANDBOX_ID, status: "running"}])
    submit
    assert_response :bad_gateway
    submit(sign(claims.merge("command" => "changed")))
    assert_response :conflict
    submit
    assert_response :ok
    assert_equal received_request, received_request
    assert_equal 1, SandboxOperation.count
  end

  test "a crash before recording a response does not wedge an operation" do
    SandboxOperation.create!(sandbox_id: SANDBOX_ID, operation_id: OPERATION_ID, runtime_id: RUNTIME_ID,
      lease_digest: Digest::SHA256.hexdigest(@lease), dispatch_deadline: 1.minute.ago)
    serve([200, {sandbox_id: SANDBOX_ID, status: "exited"}])
    submit
    assert_response :ok
    assert_equal "exited", response.parsed_body.fetch("status")
    assert_equal JSON.generate(lease: @lease), received_request.last
  end

  test "refuses to forward a mismatched runtime response" do
    serve([200, {sandbox_id: "3" * 32, status: "running"}])
    submit
    assert_response :bad_gateway
    assert_equal({"error" => "invalid_runtime_response"}, response.parsed_body)
  end

  test "concurrent retries do not dispatch while an operation has no stored response" do
    release = Queue.new
    serve([200, {sandbox_id: SANDBOX_ID, status: "running"}]) { release.pop }
    first = Thread.new do
      session = open_session
      session.post "/v1/sandboxes", params: JSON.generate(lease: @lease), headers: broker_headers
      session.response.status
    end

    assert_equal "POST /v1/sandboxes HTTP/1.1", received_request.first
    submit
    assert_response :service_unavailable
    assert_equal({"error" => "operation_pending"}, response.parsed_body)
  ensure
    if first
      release << true
      assert_equal 200, first.value
    end
  end

  private

  def submit_cancel(lease, headers: broker_headers)
    post "/v1/sandboxes/#{SANDBOX_ID}/cancel", params: JSON.generate(lease: lease), headers: headers
  end

  def cancel_grant(grant = claims.slice("aud", "sub", "iat").merge("exp" => Time.now.to_i + 30), key: SIGNING_KEY)
    sign(grant, header: {alg: "EdDSA", typ: "ap-cancel+jwt"}, key: key)
  end

  def submit(lease = @lease)
    post "/v1/sandboxes", params: JSON.generate(lease: lease), headers: broker_headers
  end

end
