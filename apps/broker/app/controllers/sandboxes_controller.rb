class SandboxesController < PlacementsController
  before_action :load_sandbox, except: :create

  def create
    lease = SandboxLaunch.new(BrokerSettings.current).call(@launch)
    report(lease, "launch")
  end

  def lifecycle
    operation = request.path_parameters.fetch(:operation)
    lease = WorkspaceOperation.new(BrokerSettings.current).call(@launch, @lease, operation)
    report(lease, operation)
  end

  def cancel
    lease = SandboxCancellation.new(BrokerSettings.current).call(@launch, @lease)
    report(lease, "cancel")
  end

  def show
    result = @lease.inspect_placement!(BrokerSettings.current)
    result.delete("workspace_ready")
    if @lease.status == "expired"
      result = {"sandbox_id" => @lease.sandbox_id, "status" => "expired"}
      result["recover_from"] = @lease.resume_from if @lease.absent_at && @lease.resume_from
      render json: result
    elsif result["status"] == "suspended" && @lease.status == "archiving"
      render json: result
    else
      raise ProvisionerClient::Unconfirmed unless result["status"] == @lease.status
      if @lease.status == "exited" && @lease.workspace_ready == false && @lease.resume_from
        result["recover_from"] = @lease.resume_from
      end
      render json: result
    end
  end

  private

  def report(lease, operation)
    Rails.logger.info("sandbox #{operation} operation_id=#{lease.operation_id} session_id=#{lease.session_id} status=#{lease.status}")
    raise ProvisionerClient::Unconfirmed if lease.status == "archiving"
    render json: {sandbox_id: lease.sandbox_id, status: lease.status}
  end

  def load_sandbox
    settings = BrokerSettings.current
    @lease = SandboxLease.authorized(settings).find_by(sandbox_id: request.path_parameters.fetch(:id))
    return refuse("unknown_sandbox", 404) unless @lease
    raise ProvisionerClient::Unconfirmed unless @lease.placed_on?(settings)
  end

end
