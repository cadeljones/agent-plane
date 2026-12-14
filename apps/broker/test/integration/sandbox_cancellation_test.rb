require_relative "../support/placements_test_case"

class SandboxCancellationTest < PlacementsTest
  test "cancel sends only a short runtime lease, reports status without output, and holds capacity until allocation expiry" do
    freeze_time do
      lease = start_command("cpus" => 2, "lease_seconds" => 40)
      token = cancellation(lease.sandbox_id)
      cancel(lease.sandbox_id, token)
      assert_receipt lease, "running"
      provider_request = @provider.requests.pop(true)
      assert_equal ["POST", "/v1/sandboxes/#{lease.sandbox_id}/cancel"], [provider_request.method, provider_request.path]
      assert_equal "Bearer #{@env.fetch('BROKER_PROVISIONER_TOKEN')}", provider_request.headers.fetch("authorization")
      assert_equal ["lease"], provider_request.body.keys
      grant = CompactJws.verify(provider_request.body.fetch("lease"), @runtime_key, type: "ap-cancel+jwt")
      assert_equal({"aud" => "lab-runtime", "sub" => lease.sandbox_id, "iat" => Time.now.to_i,
                    "exp" => payload(token).fetch("exp")}, grant)
      assert_equal "running", lease.reload.status
      submit(launch)
      assert_error 409, "capacity_exhausted"
      assert @provider.requests.empty?

      @provider.replies << ->(_request) { reply(lease.sandbox_id, "exited") }
      cancel(lease.sandbox_id, token)
      assert_receipt lease, "exited"
      @provider.requests.pop(true)
      assert_equal "exited", lease.reload.status
      assert_equal 1, SandboxLease.count
      submit(launch)
      assert_error 409, "capacity_exhausted"

      travel 40.seconds
      cancel(lease.sandbox_id, token)
      assert_error 403, "launch_not_authorized"
      cancel(lease.sandbox_id, cancellation(lease.sandbox_id))
      assert_receipt lease, "exited"
      assert @provider.requests.empty?
      submit(launch)
      assert_response :ok
    end
  end

  test "cancel independently verifies dispatcher, signed action, scope, subject, and freshness" do
    freeze_time do
      lease = start_command
      id = lease.sandbox_id
      token = cancellation(id)
      cancel(id, token, authorization: @env.fetch("BROKER_PROVISIONER_TOKEN"))
      assert_error 401, "unauthorized"
      post "/v1/sandboxes/#{id}/cancel", params: JSON.generate(launch: token, session_id: id), headers: headers
      assert_error 400, "invalid_request"
      [cancellation(id, key: @broker), cancellation(id, type: "ap-suspend+jwt"), launch].each do |wrong_token|
        cancel(id, wrong_token)
        assert_error 403, "launch_not_authorized"
      end
      [
        {"aud" => "other"}, {"project" => "other"}, {"compartment" => "other"},
        {"repository" => "other/repo"}, {"policy_revision" => "old"}, {"sub" => SecureRandom.hex(16)},
        {"session_id" => nil}, {"iat" => Time.now.to_i + 1}, {"exp" => Time.now.to_i},
        {"exp" => Time.now.to_i + 61}, {"iat" => Time.now.to_i.to_f}
      ].each do |overrides|
        cancel(id, cancellation(id, overrides))
        assert_error 403, "launch_not_authorized"
      end
      @env["BROKER_RUNTIME_ID"] = "other-runtime"
      configure
      cancel(id, token)
      assert_error 502, "provisioner_unconfirmed"
      @env["BROKER_RUNTIME_ID"] = "lab-runtime"
      @env["BROKER_PROVISIONER_URL"] = "http://127.0.0.1:1"
      configure
      cancel(id, token)
      assert_error 502, "provisioner_unconfirmed"
      assert @provider.requests.empty?
      assert_equal "running", lease.reload.status
    end
  end

  test "cancel rejects comments in the request envelope before forwarding" do
    lease = start_command
    id = lease.sandbox_id
    body = JSON.generate(launch: cancellation(id))
    post "/v1/sandboxes/#{id}/cancel", params: "/* comment */#{body}", headers: headers
    assert_error 400, "invalid_request"
    assert @provider.requests.empty?
    assert_equal "running", lease.reload.status
  end

  test "cancel rejects comments independently in the signed header and claims" do
    lease = start_command
    id = lease.sandbox_id
    token = cancellation(id)
    header, claims = token.split(".").first(2).map { |part| Base64.urlsafe_decode64(part) }
    [["/* comment */#{header}", claims], [header, "// comment\n#{claims}"]].each do |segments|
      content = segments.map { |segment| Base64.urlsafe_encode64(segment, padding: false) }.join(".")
      signature = Base64.urlsafe_encode64(@operator.sign(nil, content), padding: false)
      cancel(id, "#{content}.#{signature}")
      assert_error 403, "launch_not_authorized"
      assert @provider.requests.empty?
      assert_equal "running", lease.reload.status
    end
  end

  test "launch still accepts comments in its envelope and signed claims" do
    token = sign_payload("/* comment */#{JSON.generate(payload(launch))}")
    post "/v1/sandboxes", params: "/* comment */#{JSON.generate(launch: token)}", headers: headers
    assert_response :ok
    assert_equal "running", SandboxLease.sole.status
    assert_equal "/v1/sandboxes", @provider.requests.pop(true).path
  end

  test "cancel refuses workspace, reserved, unconfirmed, expired and unknown placements" do
    session = SecureRandom.hex(16)
    submit(workspace_launch(session))
    assert_response :ok
    workspace_id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    cancel(workspace_id, cancellation(workspace_id))
    assert_error 403, "launch_not_authorized"

    @provider.replies << ->(_request) { ["503 Unavailable", ""] }
    submit(launch)
    assert_error 502, "provisioner_unconfirmed"
    @provider.requests.pop(true)
    reserved = SandboxLease.find_by!(status: "reserved")
    id = reserved.sandbox_id
    token = cancellation(id)
    cancel(id, token)
    assert_error 409, "operation_conflict"
    reserved.update!(status: "running", signed_lease: nil)
    cancel(id, token)
    assert_error 409, "operation_conflict"
    reserved.update!(confirmed_at: Time.now, expires_at: Time.now.to_i)
    cancel(id, token)
    assert_error 409, "operation_conflict"

    unknown = SecureRandom.hex(16)
    cancel(unknown, cancellation(unknown))
    assert_error 404, "unknown_sandbox"
    assert @provider.requests.empty?
  end

  test "cancel refuses a snapshot build both during execution and after standalone output is available" do
    submit(CompactJws.sign(snapshot_claims, @operator))
    assert_response :ok
    id = response.parsed_body.fetch("sandbox_id")
    @provider.requests.pop(true)
    token = cancellation(id)

    SandboxLease.connection_pool.disconnect!
    cancel(id, token)
    assert_error 403, "launch_not_authorized"
    lifecycle(id, "suspend", SecureRandom.hex(16))
    assert_error 403, "launch_not_authorized"
    assert @provider.requests.empty?

    output = {"sandbox_id" => id, "status" => "exited", "exit_code" => 0, "stdout" => "setup output", "stderr" => ""}
    @provider.replies << ->(_) { ["200 OK", JSON.generate(output)] }
    get "/v1/sandboxes/#{id}", headers: headers
    assert_response :ok
    assert_equal output, response.parsed_body
    @provider.requests.pop(true)
    cancel(id, token)
    assert_error 403, "launch_not_authorized"
    assert @provider.requests.empty?
  end

  test "cancel refuses malformed receipts without changing command state" do
    lease = start_command
    id = lease.sandbox_id
    token = cancellation(id)
    [
      ["202 Accepted", JSON.generate(sandbox_id: id, status: "exited")],
      reply(SecureRandom.hex(16), "exited"), reply(id, "suspended"),
      ["200 OK", JSON.generate(sandbox_id: id, status: "exited", stdout: "private output")],
      ["200 OK", %({"sandbox_id":"#{id}","status":"running","status":"exited"})],
      ["200 OK", %(/* comment */{"sandbox_id":"#{id}","status":"exited"})],
      ["200 OK", "null"]
    ].each do |receipt|
      @provider.replies << ->(_request) { receipt }
      cancel(id, token)
      assert_error 502, "provisioner_unconfirmed"
      assert_equal "running", lease.reload.status
      @provider.requests.pop(true)
    end
  end

  test "a running cancel receipt cannot roll back an observed exit or change GET output" do
    lease = start_command
    id = lease.sandbox_id
    @provider.replies << lambda do |_request|
      SandboxLease.find(lease.id).confirm!("exited")
      reply(id, "running")
    end
    cancel(id, cancellation(id))
    assert_receipt lease, "exited"
    assert_equal "exited", lease.reload.status
    @provider.requests.pop(true)

    result = {"sandbox_id" => id, "status" => "exited", "exit_code" => 143, "stdout" => "partial output", "stderr" => ""}
    @provider.replies << ->(_request) { ["200 OK", JSON.generate(result)] }
    get "/v1/sandboxes/#{id}", headers: headers
    assert_response :ok
    assert_equal result, response.parsed_body
  end

  test "a running cancel receipt at allocation expiry does not revive the allocation" do
    freeze_time do
      lease = start_command("lease_seconds" => 3)
      id = lease.sandbox_id
      @provider.replies << lambda do |_request|
        travel 3.seconds
        reply(id, "running")
      end
      cancel(id, cancellation(id))
      assert_error 502, "provisioner_unconfirmed"
      assert_equal "expired", lease.reload.status
    end
  end

  private

  def start_command(overrides = {})
    submit(launch(overrides))
    assert_response :ok
    @provider.requests.pop(true)
    SandboxLease.find_by!(sandbox_id: response.parsed_body.fetch("sandbox_id"))
  end

  def cancellation(id, overrides = {}, key: @operator, type: "ap-cancel+jwt")
    claims = payload(launch).slice("aud", "project", "compartment", "repository", "policy_revision", "iat")
      .merge("exp" => Time.now.to_i + 30, "sub" => id).merge(overrides)
    CompactJws.sign(claims, key, type: type)
  end

  def cancel(id, token, authorization: @env.fetch("BROKER_DISPATCHER_TOKEN"))
    post "/v1/sandboxes/#{id}/cancel", params: JSON.generate(launch: token), headers: headers(authorization)
  end

  def assert_receipt(lease, status)
    assert_response :ok
    assert_equal({"sandbox_id" => lease.sandbox_id, "status" => status}, response.parsed_body)
  end
end
