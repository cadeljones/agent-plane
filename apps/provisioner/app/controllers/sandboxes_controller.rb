class SandboxesController < PlacementController
  before_action :load_sandbox, except: :create

  def create
    create_placement(SandboxLease, SandboxOperation, :sandbox_id) do |sandbox_id|
      runtime.create(@compact, sandbox_id: sandbox_id)
    end
  end

  def show
    forward_result(runtime.show(@placement_id))
  end

  def lifecycle
    action = request.path_parameters.fetch(:operation)
    SandboxLease.verify_lifecycle(@compact, configuration, action, @placement_id)
    forward_result(runtime.lifecycle(action, @compact, sandbox_id: @placement_id))
  end

  private

  def load_sandbox
    load_placement(SandboxOperation, :sandbox_id, :unknown_sandbox)
  end
end
