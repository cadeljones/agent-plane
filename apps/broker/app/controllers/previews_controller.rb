class PreviewsController < PlacementsController
  CONNECTING = SizedQueue.new(1)

  def create
    settings = BrokerSettings.current
    launch = PreviewLaunch.new(@launch, settings)
    return refuse("preview_busy", 503) unless CONNECTING.push(true, timeout: 0)
    begin
      grant = PreviewGrant.reserve!(settings, launch)
      grant.connect!(settings)
      render json: {preview_id: grant.preview_id, sandbox_id: grant.sandbox_id, port: grant.port,
        audience: "operator", expires_at: grant.expires_at, status: "connected"}
    ensure
      CONNECTING.pop
    end
  end

  def revoke
    settings = BrokerSettings.current
    id = request.path_parameters.fetch(:id)
    PreviewLaunch.new(@launch, settings, revoke: true).revoke!(settings, id)
    render json: {preview_id: id, status: "revoked"}
  end
end
