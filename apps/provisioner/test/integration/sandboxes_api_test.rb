require "test_helper"

class SandboxesApiTest < ActionDispatch::IntegrationTest
  include SignedLeaseFixture

  self.use_transactional_tests = false

  setup do
    SandboxOperation.delete_all
    @socket_dir = Dir.mktmpdir("prv-", "/tmp")
    @socket_path = File.join(@socket_dir, "runtime.sock")
    @server = UNIXServer.new(@socket_path)
    @requests = Queue.new
    configure(@socket_path)
    @lease = sign(claims)
  end

  teardown do
    if @worker
      @worker.kill unless @worker.join(1)
      @worker.value
    end
  ensure
    @server.close
    FileUtils.remove_entry(@socket_dir)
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

  def broker_headers(token = BROKER_TOKEN)
    {"Authorization" => "Bearer #{token}", "Content-Type" => "application/json"}
  end

  def submit(lease = @lease)
    post "/v1/sandboxes", params: JSON.generate(lease: lease), headers: broker_headers
  end

  def serve(*responses)
    @worker = Thread.new do
      responses.each do |result|
        client = @server.accept
        begin
          request_line = client.gets.chomp
          headers = {}
          while (line = client.gets) && line != "\r\n"
            name, value = line.split(":", 2)
            headers[name.downcase] = value.strip
          end
          body = client.read(headers.fetch("content-length", 0).to_i)
          @requests << [request_line, headers["authorization"], body]
          yield if block_given?
          next unless result

          status, payload = result
          encoded = JSON.generate(payload)
          client.write("HTTP/1.1 #{status} Response\r\nContent-Type: application/json\r\nContent-Length: #{encoded.bytesize}\r\nConnection: close\r\n\r\n#{encoded}")
        ensure
          client.close
        end
      end
    end
  end

  def received_request
    @requests.pop(timeout: 3) || flunk("host runtime did not receive a request")
  end
end
