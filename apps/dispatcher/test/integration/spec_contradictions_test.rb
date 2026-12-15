# frozen_string_literal: true

require "test_helper"

# Skipped-for-CI regression tests tracking direct spec contradictions in Dispatcher.
# Each test is linked to its corresponding `:failing` Varar rule in test/varar/*.steps.rb.
# Run with `RUN_VARAR_FAILING=1` to verify every test fails on `main`.
# Remove the `skip` line as each contradiction is fixed and flip the Varar rule back to `:implemented`.
class DispatcherSpecContradictionsTest < ActionDispatch::IntegrationTest
  include SandboxFixtures

  self.use_transactional_tests = false

  AUTH = {"Authorization" => "Bearer #{OPERATOR_TOKEN}"}.freeze
  SESSION_ID = "d1" * 16
  HARNESS_ID = "e1" * 16
  SANDBOX_ID = "f1" * 16

  setup do
    HostedPlacement.delete_all
    SandboxOperation.delete_all
    SessionEvent.delete_all
    SessionTranscript.delete_all
  end

  teardown do
    HostedPlacement.delete_all
    SandboxOperation.delete_all
    SessionEvent.delete_all
    SessionTranscript.delete_all
  end

  def create_running_placement
    now = Time.current
    HostedPlacement.create!(
      owner: "operator",
      broker_id: "test-broker",
      operation_id: SecureRandom.hex(16),
      launch_digest: SecureRandom.hex(32),
      project: "test-project",
      compartment: "test-compartment",
      policy_revision: "test-revision",
      repository: "owner/repo",
      harness: "pi",
      interface: "stream-json",
      model_id: "test/pi",
      session_id: SESSION_ID,
      harness_id: HARNESS_ID,
      sandbox_id: SANDBOX_ID,
      sandbox_endpoint_id: "sbx-ep-initial",
      status: "running",
      harness_state: "running",
      sandbox_state: "running",
      last_harness_activity_at: now,
      last_sandbox_activity_at: now
    )
  end

  # CAP-BROKER-MEDIATED-PROVIDERS, DISP-CAPABILITY-OPERATIONS
  test "dispatcher routes lifecycle operations through the broker rather than calling provisioner directly" do
    lifecycle_src = File.read(Rails.root.join("app/services/session_lifecycle_service.rb"))
    refute_includes lifecycle_src, "DISPATCHER_PROVISIONER_URL",
      "dispatcher must request capability operations through the broker, not directly from the provisioner"
  end

  # DISP-IDENTITY-LIFECYCLE
  test "dispatcher obtains sandbox IDs from the broker rather than fabricating local DB-only IDs" do
    placement = create_running_placement
    assert_raises(BrokerClient::Unconfirmed, "opening an additional sandbox without broker issuance must fail rather than fabricating a local ID") do
      SessionLifecycleService.open_additional_sandbox!(
        placement: placement,
        broker: nil,
        configuration: nil
      )
    end
  end

  # LIFECYCLE-HARNESS-RECOVERY-AND-HANDOFF
  test "in-place handoff closes the previous harness identity in the broker by default" do
    placement = create_running_placement
    assert_raises(BrokerClient::Unconfirmed, "handoff must require confirmed broker closure of the previous harness identity by default") do
      SessionLifecycleService.recover_or_handoff_harness!(
        placement: placement,
        broker: nil,
        target_harness: "claude"
      )
    end
  end

  # LIFECYCLE-ARCHIVE-AND-LRU-EVICTION
  test "archiving a running session revokes its broker identities" do
    placement = create_running_placement
    placement.archive!(reason: "explicit_archive")
    assert placement.reload.identity_closed_at.present?,
      "archiving a running session must revoke its broker identity and record identity_closed_at"
  end

  # LIFECYCLE-STARTUP-FAILURE-CLEANUP
  test "startup failure closes opened session identity even when no sandbox was opened" do
    src = File.read(Rails.root.join("app/services/hosted_launch.rb"))
    refute_includes src, "if has_open_sandboxes",
      "HostedLaunch.start_with_rollback! must close opened session identity on startup failure even when no sandbox was opened"
  end

  # CLI-AP-HARNESS-PASSTHROUGH
  test "hosted session launch accepts forwarded harness args from ap <harness>" do
    allowed = HostedLaunch::CLAIMS + HostedLaunch::OPTIONAL_CLAIMS
    assert_includes allowed, "args",
      "HostedLaunch must accept forwarded 'args' from ap <harness>"
  end
end
