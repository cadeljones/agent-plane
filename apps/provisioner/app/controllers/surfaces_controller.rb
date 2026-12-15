# frozen_string_literal: true

require "json"

class SurfacesController < ActionController::API
  MAX_BODY_BYTES = 32 * 1024

  before_action :authenticate_broker

  def index
    surfaces = ComputeSurfaceRegistry.default.all.map(&:to_h)
    render json: {"surfaces" => surfaces}
  end

  def place
    return render_error(:unsupported_media_type, 415) unless request.media_type == "application/json"

    raw = request.body.read(MAX_BODY_BYTES + 1)
    return render_error(:invalid_request, 400) unless raw && raw.bytesize <= MAX_BODY_BYTES

    body = JSON.parse(raw, allow_comments: false, allow_duplicate_key: false)
    return render_error(:invalid_request, 400) unless body.is_a?(Hash)

    workload = body["workload"].to_s.strip.downcase
    case workload
    when "harness"
      result = HostedHarnessPlacementService.new.place!(
        harness: body["harness"],
        interface: body["interface"],
        session_id: body["session_id"],
        model_id: body["model_id"],
        model_url: body["model_url"],
        harness_id: body["harness_id"],
        mcp_url: body["mcp_url"],
        mcp_servers: body["mcp_servers"],
        sandbox_id: body["sandbox_id"],
        sandbox_endpoint: body["sandbox_endpoint"],
        required_surfaces: body["required_surfaces"] || body["compute_surfaces"],
        preferred_surfaces: body["preferred_surfaces"],
        features: body["features"],
        resources: body["resources"] || {},
        os: body["os"],
        arch: body["arch"]
      )
      render json: result, status: 200
    when "sandbox"
      placement = SurfacePlacementService.new.place!(
        workload: "sandbox",
        runtime: body["runtime"],
        resources: body["resources"] || {},
        features: body["features"] || [],
        os: body["os"],
        arch: body["arch"],
        required_surfaces: body["required_surfaces"] || body["compute_surfaces"] || [],
        preferred_surfaces: body["preferred_surfaces"] || []
      )
      surface = placement[:surface]
      render json: {
        "workload" => "sandbox",
        "compute_surface" => surface.id,
        "surface_kind" => surface.kind,
        "surface_tier" => surface.tier,
        "runtimes" => surface.runtimes,
        "tried_surfaces" => placement[:tried]
      }, status: 200
    else
      render_error(:invalid_workload, 422)
    end
  rescue JSON::ParserError
    render_error(:invalid_request, 400)
  rescue HostedHarnessPlacementService::UnsupportedHarnessError => e
    render json: {error: "unsupported_harness", reason: e.message}, status: 422
  rescue HostedHarnessPlacementService::PlacementError => e
    render json: {error: "invalid_placement", reason: e.message}, status: 422
  rescue SurfacePlacementService::NoQualifyingSurfaceError => e
    render json: {error: "no_qualifying_surface", reason: e.message}, status: 503
  end

  private

  def authenticate_broker
    response.headers["Cache-Control"] = "no-store"
    config = Rails.application.config.x.provisioner
    return if ActiveSupport::SecurityUtils.secure_compare(request.authorization.to_s, config.broker_authorization)

    response.headers["WWW-Authenticate"] = "Bearer"
    render_error(:unauthorized, 401)
  end

  def render_error(error, status)
    render json: {error: error}, status: status
  end
end
