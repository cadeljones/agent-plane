require "test_helper"
require_relative "../support/preview_lease_fixture"
require_relative "../support/runtime_socket_fixture"

class PreviewsApiTest < ActionDispatch::IntegrationTest
  include SignedLeaseFixture
  include PreviewLeaseFixture
  include RuntimeSocketFixture

  PATH = "/v1/previews"
  CONNECTED = {"preview_id" => PREVIEW_ID, "status" => "connected"}.freeze

  self.use_transactional_tests = false

  setup do
    SandboxOperation.delete_all
    start_runtime_fixture
    @lease = sign_preview
  end

  teardown do
    stop_runtime_fixture
  end

  test "forwards the exact request to the pinned runtime again after success and respects current refusal" do
    serve([200, {sandbox_id: SANDBOX_ID, status: "starting"}], [200, CONNECTED], [409, {error: @lease}], [200, CONNECTED])
    workspace = {id: SANDBOX_ID, session_id: SESSION_ID, project: "owner/repo", compartment: "personal",
      token_sha256: "e" * 64, resume_from: nil}
    launch = sign(claims.except("command").merge("workspace" => workspace))
    post "/v1/sandboxes", params: JSON.generate(lease: launch), headers: broker_headers
    assert_response :ok
    assert_equal "POST /v1/sandboxes HTTP/1.1", received_request.first
    recorded = SandboxOperation.sole.attributes

    body = "{ \n \"lease\" : #{@lease.to_json} \n}\n"
    [200, 409, 200].each do |status|
      post PATH, params: body, headers: broker_headers
      assert_response status
      assert_equal(status == 200 ? CONNECTED : {"error" => "runtime_rejected"}, response.parsed_body)
      assert_equal "no-store", response.headers["Cache-Control"]
      assert_equal ["POST #{PATH} HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", body], received_request
    end

    assert_equal recorded, SandboxOperation.sole.attributes
    delete "#{PATH}/#{PREVIEW_ID}", headers: broker_headers
    assert_response :not_found
  end

  test "forwards previews for a pinned queued Nomad workspace and lets the runtime decide readiness" do
    configure(@socket_path, surface: "nomad")
    serve([202, ""], [409, {error: "workspace_not_ready"}], [200, CONNECTED])
    workspace = {id: SANDBOX_ID, session_id: SESSION_ID, project: "owner/repo", compartment: "personal",
      token_sha256: "e" * 64, resume_from: nil}
    launch = sign(claims.except("command").merge("workspace" => workspace))
    post "/v1/nomad/sandboxes", params: JSON.generate(lease: launch), headers: broker_headers
    assert_response :accepted
    assert_equal "POST /v1/nomad/sandboxes HTTP/1.1", received_request.first
    operation = SandboxOperation.sole
    assert_equal 202, operation.response_status

    [409, 200].each do |status|
      submit
      assert_response status
      assert_equal(status == 200 ? CONNECTED : {"error" => "runtime_rejected"}, response.parsed_body)
      assert_equal ["POST #{PATH} HTTP/1.1", "Bearer #{RUNTIME_TOKEN}", JSON.generate(lease: @lease)], received_request
    end
    assert_equal 202, operation.reload.response_status
  end

  test "refuses bad authentication, envelopes and preview leases without contacting runtime" do
    post PATH, params: "{malformed", headers: broker_headers(RUNTIME_TOKEN)
    assert_response :unauthorized
    assert_equal "Bearer", response.headers["WWW-Authenticate"]
    post PATH, params: JSON.generate(lease: @lease), headers: {"Authorization" => "Bearer #{BROKER_TOKEN}"}
    assert_response :unsupported_media_type
    ["{malformed", '[]', '{"lease":"one","lease":"two"}', JSON.generate(lease: @lease, host: "elsewhere"), " " * 65_537].each do |body|
      post PATH, params: body, headers: broker_headers
      assert_response :bad_request
    end
    [nil, sign(claims), sign_preview(preview_claims.merge("aud" => "another-host"))].each do |invalid|
      submit(invalid)
      assert_response :forbidden
      assert_equal({"error" => "invalid_lease"}, response.parsed_body)
    end
    assert_no_runtime_contact
    assert_equal 0, SandboxOperation.count
  end

  test "refuses an unknown placement, wrong host pin or unsuccessful launch without dispatching" do
    submit
    assert_response :not_found
    assert_equal({"error" => "unknown_sandbox"}, response.parsed_body)
    operation = record_placement(runtime_id: "another-host")
    submit
    assert_response :service_unavailable
    assert_equal({"error" => "runtime_not_configured"}, response.parsed_body)

    [nil, 202, 403].each do |status|
      operation.update!(runtime_id: RUNTIME_ID, response_status: status)
      submit
      assert_response :conflict
      assert_equal({"error" => "sandbox_not_placed"}, response.parsed_body)
    end
    assert_no_runtime_contact
  end

  test "does not dispatch when placement lookup crosses preview expiry" do
    record_placement
    freeze_time
    now = Time.now.to_i
    lease = sign_preview(preview_claims(now).merge("exp" => now + 1))
    expire_lease = ->(*, payload) do
      travel_to(Time.at(now + 1)) if payload[:name] == "SandboxOperation Load"
    end
    ActiveSupport::Notifications.subscribed(expire_lease, "sql.active_record") { submit(lease) }

    assert_response :forbidden
    assert_equal({"error" => "invalid_lease"}, response.parsed_body)
    assert_no_runtime_contact
  end

  test "rejects invalid runtime successes and does not expose private response bodies" do
    record_placement
    duplicate = %({"preview_id":"#{PREVIEW_ID}","status":"connected","status":"connected"})
    serve([200, CONNECTED.merge("echo" => @lease)], [200, CONNECTED.merge("preview_id" => SANDBOX_ID)],
      [200, CONNECTED.merge("status" => "starting")], [200, duplicate],
      [200, "/*comment*/#{JSON.generate(CONNECTED)}"], [200, "\xff".b], [201, CONNECTED], [302, CONNECTED],
      [403, {error: @lease}], [503, {error: @lease}])

    8.times do
      submit
      assert_response :bad_gateway
      assert_equal({"error" => "invalid_runtime_response"}, response.parsed_body)
      received_request
    end
    [403, 503].each do |status|
      submit
      assert_response status
      assert_equal({"error" => "runtime_rejected"}, response.parsed_body)
      received_request
    end
  end

  test "bounds runtime replies and allows a retry after a transport failure" do
    record_placement
    serve(nil, [200, JSON.generate(CONNECTED).ljust(4097)], lambda do |client|
      client.write("HTTP/1.1 409 Response\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1001\r\n")
    end, [200, CONNECTED])
    3.times do
      submit
      assert_response :bad_gateway
      assert_equal({"error" => "runtime_unavailable"}, response.parsed_body)
      received_request
    end
    submit
    assert_response :ok
    assert_equal CONNECTED, response.parsed_body
    received_request
  end

  private

  def record_placement(runtime_id: RUNTIME_ID)
    SandboxOperation.create!(sandbox_id: SANDBOX_ID, operation_id: OPERATION_ID, runtime_id: runtime_id,
      lease_digest: "workspace-lease-digest", response_status: 200)
  end

  def assert_no_runtime_contact
    assert_equal :wait_readable, @server.accept_nonblock(exception: false)
  end

  def submit(lease = @lease)
    post PATH, params: JSON.generate(lease: lease), headers: broker_headers
  end
end
