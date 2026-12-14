require "json"

class ProjectsController < OperatorController
  MAX_RESOLVE_BYTES = 16 * 1024
  ALLOWED_KEYS = %w[repository project visibility template].freeze

  def index
    catalog = configuration.catalog
    persisted = scoped_projects.order(:name).index_by(&:name)

    entries = {}
    if catalog
      catalog.projects.each_value do |declared|
        entries[declared.name] = {
          "name" => declared.name,
          "title" => declared.title,
          "compartment" => declared.compartment,
          "inference_policy" => declared.inference_policy,
          "default_template" => declared.default_template,
          "snapshot_template" => declared.snapshot_template,
          "repositories" => declared.repositories,
          "setup_script" => declared.setup_script,
          "resume_script" => declared.resume_script,
          "source" => "declared",
          "policy_revision" => catalog.resolved_revision
        }
      end
    end

    persisted.each do |name, record|
      entries[name] = record.as_api_json
    end

    render json: {
      projects: entries.keys.sort.map { |name| entries.fetch(name) },
      policy_revision: catalog&.resolved_revision || configuration.launch_bindings.fetch("policy_revision")
    }
  end

  def resolve
    catalog = configuration.catalog
    return render_error("catalog_not_configured", 503) unless catalog
    return render_error("invalid_request", 400) unless request.media_type == "application/json" && request.query_string.empty?

    body = parse_resolve_body
    return render_error("invalid_request", 400) unless body

    resolved = catalog.resolve_project(
      repository: body["repository"],
      project: body["project"],
      visibility: body["visibility"],
      template: body["template"]
    )
    record = Project.record_resolved!(owner: @owner, broker_id: configuration.broker_id, resolved: resolved)

    render json: {
      project: record.as_api_json,
      template: resolved.template.name,
      policy_revision: resolved.policy_revision
    }
  rescue TemplateCatalog::InvalidRepository
    render_error("invalid_repository", 422)
  rescue TemplateCatalog::UnmatchedRepository
    render_error("repository_not_allowed", 403)
  rescue TemplateCatalog::UnknownProject
    render_error("project_not_allowed", 403)
  rescue TemplateCatalog::TemplateNotAllowed
    render_error("template_not_allowed", 403)
  end

  private

  def scoped_projects
    Project.where(owner: @owner, broker_id: configuration.broker_id)
  end

  def parse_resolve_body
    bytes = request.body.read(MAX_RESOLVE_BYTES + 1)
    return nil if bytes.nil? || bytes.bytesize > MAX_RESOLVE_BYTES

    parsed = JSON.parse(bytes, allow_comments: false, allow_duplicate_key: false, max_nesting: 4)
    return nil unless parsed.is_a?(Hash)
    return nil unless (parsed.keys - ALLOWED_KEYS).empty?
    return nil unless parsed.values.all? { |value| value.nil? || value.is_a?(String) }

    parsed
  rescue JSON::ParserError
    nil
  end
end
