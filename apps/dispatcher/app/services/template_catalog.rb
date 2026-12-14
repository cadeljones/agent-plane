require "open3"
require "yaml"

class TemplateCatalog
  REVISION_PATTERN = /\A[A-Za-z0-9][A-Za-z0-9._\/-]{0,127}\z/
  GITHUB_OWNER = /\A[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*\z/
  GITHUB_REPO = /\A[A-Za-z0-9_.-]{1,100}\z/
  ALLOWED_SCOPES = %w[reusable project-pinned compartment-pinned].freeze
  ALLOWED_VISIBILITIES = %w[public private].freeze

  class Error < StandardError; end
  class UnknownRevision < Error; end
  class SupersededRevision < Error; end
  class InvalidCatalog < Error; end
  class InvalidRepository < Error; end
  class UnmatchedRepository < Error; end
  class UnknownProject < Error; end
  class TemplateNotAllowed < Error; end
  class InvalidBinding < Error; end

  DeclaredProject = Data.define(
    :name, :title, :compartment, :inference_policy, :default_template,
    :snapshot_template, :repositories, :setup_script, :resume_script, :git_author, :pinned
  )

  ProjectRule = Data.define(
    :owner, :visibility, :compartment, :inference_policy, :default_template, :snapshot_template, :git_author
  )

  Template = Data.define(
    :name, :scope, :description, :inference_policy, :harness, :default_model,
    :model_set, :model_route, :allowed_projects, :allowed_compartments
  ) do
    def allowed_for?(project:, compartment:)
      return false if !allowed_projects.empty? && !allowed_projects.include?(project)
      return false if !allowed_compartments.empty? && !allowed_compartments.include?(compartment)

      true
    end
  end

  ResolvedProject = Data.define(
    :name, :title, :compartment, :inference_policy, :default_template,
    :snapshot_template, :repositories, :setup_script, :resume_script,
    :source, :template, :policy_revision
  )

  attr_reader :path, :revision, :resolved_revision, :projects, :project_rules, :templates, :routes, :models

  def self.load(path, revision:)
    new(path, revision: revision)
  end

  def self.normalize_repository(raw)
    raise InvalidRepository, "Repository must be a string" unless raw.is_a?(String)

    cleaned = raw.strip
    cleaned = cleaned.sub(%r{\Ahttps?://github\.com/}, "").sub(/\Agit@github\.com:/, "").sub(/\.git\z/, "")
    parts = cleaned.split("/", -1)
    unless parts.length == 2
      raise InvalidRepository, "Invalid repository slug: #{raw}"
    end

    owner, repo = parts
    unless owner.bytesize <= 39 && GITHUB_OWNER.match?(owner) && GITHUB_REPO.match?(repo) && !%w[. ..].include?(repo)
      raise InvalidRepository, "Invalid repository slug: #{raw}"
    end

    "#{owner}/#{repo}"
  end

  def initialize(path, revision:)
    raise InvalidCatalog, "Catalog path must be an existing directory" unless path.is_a?(String) && File.directory?(path)
    raise UnknownRevision, "Catalog revision is invalid" unless valid_revision_string?(revision)

    @path = File.expand_path(path).freeze
    @revision = revision.dup.freeze
    @git = git_repository?(@path)
    @resolved_revision = @git ? resolve_git_commit!(@revision) : @revision
    @routes = load_optional_routes
    @models = load_optional_models
    @templates = load_templates
    @projects, @project_rules = load_projects
    validate!
    freeze
  end

  def git?
    @git
  end

  def accepted_revisions
    [@revision, @resolved_revision].uniq.freeze
  end

  def current_revision?(candidate)
    candidate.is_a?(String) && accepted_revisions.include?(candidate)
  end

  def superseded_revision?(candidate)
    return false unless @git && valid_revision_string?(candidate)
    return false if current_revision?(candidate)

    commit_exists?(candidate)
  end

  def resolve_project(repository: nil, project: nil, visibility: nil, template: nil)
    if visibility && !ALLOWED_VISIBILITIES.include?(visibility)
      raise InvalidRepository, "Visibility must be public or private"
    end

    if scratch_request?(repository: repository, project: project)
      declared = @projects["scratch"]
      raise UnknownProject, "Scratch project is not declared in catalog" unless declared

      return build_resolved(declared, source: "declared", requested_template: template)
    end

    if project && !project.empty?
      declared = @projects[project]
      if declared
        if repository && !repository.empty?
          slug = self.class.normalize_repository(repository)
          if !declared.repositories.empty? && !declared.repositories.include?(slug)
            raise UnmatchedRepository, "Repository #{slug} does not belong to project #{project}"
          end
        end
        return build_resolved(declared, source: "declared", requested_template: template)
      end

      if repository.nil? || repository.empty?
        if project.include?("/")
          repository = project
        else
          raise UnknownProject, "Unknown project: #{project}"
        end
      end
    end

    slug = self.class.normalize_repository(repository)
    declared = @projects.values.find { |entry| entry.repositories.include?(slug) || entry.name == slug }
    return build_resolved(declared, source: "declared", requested_template: template) if declared

    owner = slug.split("/", 2).first
    rule = match_rule(owner, visibility: visibility)
    raise UnmatchedRepository, "Repository #{slug} matched no declared project or project rule" unless rule

    tpl = select_template!(rule.default_template, requested_template: template, project: slug, compartment: rule.compartment)
    ResolvedProject.new(
      name: slug,
      title: slug,
      compartment: rule.compartment,
      inference_policy: rule.inference_policy,
      default_template: rule.default_template,
      snapshot_template: rule.snapshot_template,
      repositories: [slug].freeze,
      setup_script: nil,
      resume_script: nil,
      source: "rule",
      template: tpl,
      policy_revision: @resolved_revision
    )
  end

  def verify_binding!(project:, compartment:, repository:, template: nil, harness: nil, model_id: nil, visibility: nil)
    raise InvalidBinding, "Missing project or compartment" if blank?(project) || blank?(compartment)

    resolved = if project == "scratch"
      declared = @projects["scratch"]
      raise InvalidBinding, "Scratch project is not declared" unless declared
      unless repository.nil? || repository.empty? || repository == "scratch"
        raise InvalidBinding, "Scratch project cannot bind to repository #{repository}"
      end
      build_resolved(declared, source: "declared", requested_template: template)
    elsif (declared = @projects[project])
      if !declared.repositories.empty?
        slug = self.class.normalize_repository(repository)
        raise InvalidBinding, "Repository #{slug} is not in declared project #{project}" unless declared.repositories.include?(slug)
      elsif !blank?(repository) && repository != project
        raise InvalidBinding, "Project #{project} declares no repositories"
      end
      build_resolved(declared, source: "declared", requested_template: template)
    else
      slug = self.class.normalize_repository(repository)
      raise InvalidBinding, "Rule-derived project name must match repository #{slug}" unless project == slug

      resolve_project(repository: slug, visibility: visibility, template: template)
    end

    raise InvalidBinding, "Compartment mismatch for project #{project}" unless resolved.compartment == compartment

    if harness || model_id
      verify_inference_binding!(resolved, harness: harness, model_id: model_id)
    end

    resolved
  rescue InvalidRepository, UnmatchedRepository, UnknownProject, TemplateNotAllowed => error
    raise InvalidBinding, error.message
  end

  private

  def scratch_request?(repository:, project:)
    project == "scratch" || repository == "scratch" || (blank?(repository) && blank?(project))
  end

  def build_resolved(declared, source:, requested_template:)
    tpl = select_template!(
      declared.default_template,
      requested_template: requested_template,
      project: declared.name,
      compartment: declared.compartment
    )
    ResolvedProject.new(
      name: declared.name,
      title: declared.title,
      compartment: declared.compartment,
      inference_policy: declared.inference_policy,
      default_template: declared.default_template,
      snapshot_template: declared.snapshot_template,
      repositories: declared.repositories,
      setup_script: declared.setup_script,
      resume_script: declared.resume_script,
      source: source,
      template: tpl,
      policy_revision: @resolved_revision
    )
  end

  def select_template!(default_name, requested_template:, project:, compartment:)
    name = blank?(requested_template) ? default_name : requested_template
    tpl = @templates[name]
    raise TemplateNotAllowed, "Unknown template: #{name}" unless tpl
    unless tpl.allowed_for?(project: project, compartment: compartment)
      raise TemplateNotAllowed, "Template #{name} is not allowed for project #{project} in compartment #{compartment}"
    end

    tpl
  end

  def match_rule(owner, visibility:)
    @project_rules.find do |rule|
      owner_match = rule.owner == "*" || rule.owner.casecmp?(owner)
      next false unless owner_match
      next true if rule.visibility.nil?

      rule.visibility == visibility
    end
  end

  def verify_inference_binding!(resolved, harness:, model_id:)
    tpl = resolved.template
    if model_id && !tpl.model_set.include?(model_id)
      raise InvalidBinding, "Model #{model_id} is not in template #{tpl.name} model set"
    end

    return if @models.empty? && @routes.empty?

    effective_policy = resolved.inference_policy == "unrestricted" ? tpl.inference_policy : resolved.inference_policy
    matching_entries = @models.select { |entry| entry["id"] == model_id }
    raise InvalidBinding, "Model #{model_id} is not in catalog models" if !@models.empty? && matching_entries.empty?

    if !matching_entries.empty?
      permitted = matching_entries.any? do |entry|
        next false if harness && entry["harnesses"].is_a?(Array) && !entry["harnesses"].empty? && !entry["harnesses"].include?(harness)

        route = @routes[entry["route"]]
        next true if @routes.empty?
        next false unless route

        route_accepts?(route, policy: effective_policy, harness: harness)
      end
      raise InvalidBinding, "Model #{model_id} is not allowed for harness #{harness} under policy #{effective_policy}" unless permitted
    elsif tpl.model_route && @routes.key?(tpl.model_route)
      unless route_accepts?(@routes.fetch(tpl.model_route), policy: effective_policy, harness: harness)
        raise InvalidBinding, "Route #{tpl.model_route} does not accept harness #{harness} under policy #{effective_policy}"
      end
    end
  end

  def route_accepts?(route, policy:, harness:)
    policies = route["inference_policies"]
    if policies.is_a?(Array) && !policies.empty? && !policies.include?(policy)
      return false
    end

    harnesses = route["allowed_harnesses"]
    if harness && harnesses.is_a?(Array) && !harnesses.empty? && !harnesses.include?(harness)
      return false
    end

    true
  end

  def valid_revision_string?(value)
    value.is_a?(String) && REVISION_PATTERN.match?(value) && !value.include?("..")
  end

  def git_repository?(dir)
    _out, _err, status = Open3.capture3("git", "-C", dir, "rev-parse", "--git-dir")
    status.success?
  rescue Errno::ENOENT
    false
  end

  def resolve_git_commit!(rev)
    out, _err, status = Open3.capture3("git", "-C", @path, "rev-parse", "--verify", "--quiet", "#{rev}^{commit}")
    raise UnknownRevision, "Unknown catalog revision: #{rev}" unless status.success?

    sha = out.strip
    raise UnknownRevision, "Invalid commit SHA for revision: #{rev}" unless /\A[0-9a-f]{40}\z/.match?(sha)

    sha.freeze
  end

  def commit_exists?(rev)
    _out, _err, status = Open3.capture3("git", "-C", @path, "rev-parse", "--verify", "--quiet", "#{rev}^{commit}")
    status.success?
  end

  def read_catalog_file(relpath, required: true)
    if @git
      out, _err, status = Open3.capture3("git", "-C", @path, "show", "#{@resolved_revision}:#{relpath}")
      return out if status.success?
      raise InvalidCatalog, "Missing required catalog file: #{relpath}" if required

      nil
    else
      full = File.join(@path, relpath)
      return File.read(full) if File.file?(full)
      raise InvalidCatalog, "Missing required catalog file: #{relpath}" if required

      nil
    end
  end

  def list_template_files
    if @git
      out, _err, status = Open3.capture3("git", "-C", @path, "ls-tree", "--name-only", @resolved_revision, "templates/")
      raise InvalidCatalog, "Missing templates/ directory in catalog" unless status.success?

      out.lines.map(&:strip).select { |entry| entry.end_with?(".yml") }.sort
    else
      dir = File.join(@path, "templates")
      raise InvalidCatalog, "Missing templates/ directory in catalog" unless File.directory?(dir)

      Dir.children(dir).select { |entry| entry.end_with?(".yml") && File.file?(File.join(dir, entry)) }
        .map { |entry| "templates/#{entry}" }.sort
    end
  end

  def parse_yaml(content, source:)
    data = YAML.safe_load(content, permitted_classes: [], permitted_symbols: [], aliases: false)
    raise InvalidCatalog, "#{source} must parse as a YAML mapping" unless data.is_a?(Hash)

    data
  rescue Psych::Exception => error
    raise InvalidCatalog, "Invalid YAML in #{source}: #{error.message}"
  end

  def load_optional_routes
    content = read_catalog_file("routes.yml", required: false)
    return {}.freeze unless content

    data = parse_yaml(content, source: "routes.yml")
    data.transform_values { |val| val.is_a?(Hash) ? val.freeze : raise(InvalidCatalog, "Invalid route entry in routes.yml") }.freeze
  end

  def load_optional_models
    content = read_catalog_file("models.yml", required: false)
    return [].freeze unless content

    data = parse_yaml(content, source: "models.yml")
    list = data["models"]
    raise InvalidCatalog, "models.yml must define a models array" unless list.is_a?(Array)

    list.each do |entry|
      raise InvalidCatalog, "Invalid model entry in models.yml" unless entry.is_a?(Hash) && !blank?(entry["id"])
    end
    list.freeze
  end

  def load_templates
    files = list_template_files
    raise InvalidCatalog, "Catalog must define at least one template" if files.empty?

    result = {}
    files.each do |relpath|
      data = parse_yaml(read_catalog_file(relpath), source: relpath)
      tpl = build_template(data, source: relpath)
      raise InvalidCatalog, "Duplicate template name: #{tpl.name}" if result.key?(tpl.name)

      result[tpl.name] = tpl
    end
    result.freeze
  end

  def build_template(data, source:)
    name = data["name"]
    raise InvalidCatalog, "Template in #{source} missing required name" if blank?(name)

    scope = data.fetch("scope", "reusable")
    raise InvalidCatalog, "Template #{name} has invalid scope: #{scope}" unless ALLOWED_SCOPES.include?(scope)

    default_model = data["default_model"] || data["model"]
    raise InvalidCatalog, "Template #{name} missing required model/default_model" if blank?(default_model)

    raw_models = data.key?("model_set") ? data["model_set"] : data["models"]
    model_set = if raw_models.nil?
      [default_model]
    else
      unless raw_models.is_a?(Array) && !raw_models.empty? && raw_models.all? { |item| item.is_a?(String) && !item.strip.empty? }
        raise InvalidCatalog, "Template #{name} model_set must be a non-empty array of model IDs"
      end
      raw_models.uniq
    end

    unless model_set.include?(default_model)
      raise InvalidCatalog, "Template #{name} default model #{default_model} is not in its model set"
    end

    singular_project = (scope == "project-pinned" || data["compartment"].nil?) ? data["project"] : nil
    allowed_projects = normalize_string_list(data["allowed_projects"], singular: singular_project, field: "allowed_projects", source: name)
    allowed_compartments = normalize_string_list(data["allowed_compartments"], singular: data["compartment"], field: "allowed_compartments", source: name)

    if scope == "project-pinned" && allowed_projects.empty?
      raise InvalidCatalog, "Project-pinned template #{name} must declare project or allowed_projects"
    end
    if scope == "compartment-pinned" && allowed_compartments.empty?
      raise InvalidCatalog, "Compartment-pinned template #{name} must declare compartment or allowed_compartments"
    end

    inference_policy = blank?(data["inference_policy"]) ? "unrestricted" : data["inference_policy"]

    Template.new(
      name: name.freeze,
      scope: scope.freeze,
      description: data["description"]&.to_s&.freeze,
      inference_policy: inference_policy.freeze,
      harness: data["harness"]&.to_s&.freeze,
      default_model: default_model.freeze,
      model_set: model_set.map(&:freeze).freeze,
      model_route: data["model_route"]&.to_s&.freeze,
      allowed_projects: allowed_projects.freeze,
      allowed_compartments: allowed_compartments.freeze
    )
  end

  def load_projects
    data = parse_yaml(read_catalog_file("projects.yml"), source: "projects.yml")
    global_default = data["default_template"]

    projects = {}
    Array(data["projects"]).each do |entry|
      raise InvalidCatalog, "Project entry in projects.yml must be a mapping" unless entry.is_a?(Hash)

      name = entry["name"]
      compartment = entry["compartment"]
      raise InvalidCatalog, "Declared project missing name" if blank?(name)
      raise InvalidCatalog, "Declared project #{name} missing compartment" if blank?(compartment)
      raise InvalidCatalog, "Duplicate declared project: #{name}" if projects.key?(name)

      raw_policy = entry["inference_policy"]
      if name == "scratch" && blank?(raw_policy)
        raise InvalidCatalog, "Declared scratch project must specify an explicit inference_policy"
      end
      inference_policy = blank?(raw_policy) ? "unrestricted" : raw_policy

      default_template = entry["default_template"] || global_default
      raise InvalidCatalog, "Declared project #{name} missing default_template" if blank?(default_template)

      repos = parse_project_repositories(entry["repositories"], project: name)

      projects[name] = DeclaredProject.new(
        name: name.freeze,
        title: (entry["title"] || name).to_s.freeze,
        compartment: compartment.freeze,
        inference_policy: inference_policy.freeze,
        default_template: default_template.freeze,
        snapshot_template: entry["snapshot_template"]&.to_s&.freeze,
        repositories: repos.freeze,
        setup_script: entry["setup"]&.to_s&.freeze,
        resume_script: entry["resume"]&.to_s&.freeze,
        git_author: entry["git_author"]&.to_s&.freeze,
        pinned: !!entry["pinned"]
      )
    end

    rules = Array(data["project_rules"]).map do |entry|
      raise InvalidCatalog, "Project rule in projects.yml must be a mapping" unless entry.is_a?(Hash)

      owner = entry["owner"]
      compartment = entry["compartment"]
      raise InvalidCatalog, "Project rule missing owner" if blank?(owner)
      unless owner == "*" || (owner.bytesize <= 39 && GITHUB_OWNER.match?(owner))
        raise InvalidCatalog, "Project rule has invalid owner: #{owner}"
      end
      raise InvalidCatalog, "Project rule for #{owner} missing compartment" if blank?(compartment)

      visibility = entry["visibility"]
      if !visibility.nil? && !ALLOWED_VISIBILITIES.include?(visibility)
        raise InvalidCatalog, "Project rule for #{owner} has invalid visibility: #{visibility}"
      end

      default_template = entry["default_template"] || global_default
      raise InvalidCatalog, "Project rule for #{owner} missing default_template" if blank?(default_template)

      inference_policy = blank?(entry["inference_policy"]) ? "unrestricted" : entry["inference_policy"]

      ProjectRule.new(
        owner: owner.freeze,
        visibility: visibility&.freeze,
        compartment: compartment.freeze,
        inference_policy: inference_policy.freeze,
        default_template: default_template.freeze,
        snapshot_template: entry["snapshot_template"]&.to_s&.freeze,
        git_author: entry["git_author"]&.to_s&.freeze
      )
    end

    [projects.freeze, rules.freeze]
  end

  def parse_project_repositories(raw, project:)
    return [] if raw.nil?
    raise InvalidCatalog, "Project #{project} repositories must be an array" unless raw.is_a?(Array)

    raw.map do |item|
      url = item.is_a?(Hash) ? item["url"] : item
      self.class.normalize_repository(url)
    end.uniq
  rescue InvalidRepository => error
    raise InvalidCatalog, "Project #{project} has invalid repository: #{error.message}"
  end

  def validate!
    @templates.each_value do |tpl|
      if tpl.model_route && !@routes.empty? && !@routes.key?(tpl.model_route)
        raise InvalidCatalog, "Template #{tpl.name} references unknown model_route: #{tpl.model_route}"
      end

      next if @models.empty?

      tpl.model_set.each do |model_id|
        candidates = @models.select { |entry| entry["id"] == model_id }
        if candidates.empty?
          raise InvalidCatalog, "Template #{tpl.name} model #{model_id} is not defined in models.yml"
        end

        allowed = candidates.any? do |entry|
          next false if tpl.model_route && entry["route"] != tpl.model_route
          next false if tpl.harness && entry["harnesses"].is_a?(Array) && !entry["harnesses"].empty? && !entry["harnesses"].include?(tpl.harness)
          next true if @routes.empty?

          route = @routes[entry["route"]]
          route && route_accepts?(route, policy: tpl.inference_policy, harness: tpl.harness)
        end

        unless allowed
          raise InvalidCatalog, "Template #{tpl.name} model #{model_id} has no allowed route for harness #{tpl.harness} and policy #{tpl.inference_policy}"
        end
      end
    end

    @projects.each_value do |proj|
      validate_template_ref!(proj.default_template, project: proj.name, compartment: proj.compartment, context: "project #{proj.name}")
      if proj.snapshot_template
        validate_template_ref!(proj.snapshot_template, project: proj.name, compartment: proj.compartment, context: "project #{proj.name} snapshot_template")
      end
    end

    @project_rules.each do |rule|
      tpl = @templates[rule.default_template]
      raise InvalidCatalog, "Project rule for #{rule.owner} references unknown template: #{rule.default_template}" unless tpl
      if !tpl.allowed_projects.empty?
        raise InvalidCatalog, "Project rule for #{rule.owner} cannot use project-pinned template #{tpl.name}"
      end
      if !tpl.allowed_compartments.empty? && !tpl.allowed_compartments.include?(rule.compartment)
        raise InvalidCatalog, "Project rule for #{rule.owner} template #{tpl.name} is not allowed in compartment #{rule.compartment}"
      end
    end
  end

  def validate_template_ref!(template_name, project:, compartment:, context:)
    tpl = @templates[template_name]
    raise InvalidCatalog, "#{context} references unknown template: #{template_name}" unless tpl
    unless tpl.allowed_for?(project: project, compartment: compartment)
      raise InvalidCatalog, "#{context} template #{template_name} is not allowed in compartment #{compartment}"
    end
  end

  def normalize_string_list(list, singular:, field:, source:)
    values = []
    if !list.nil?
      raise InvalidCatalog, "Template #{source} #{field} must be an array" unless list.is_a?(Array)
      list.each do |item|
        raise InvalidCatalog, "Template #{source} #{field} entries must be non-blank strings" if blank?(item)
        values << item.freeze
      end
    end
    if !singular.nil?
      raise InvalidCatalog, "Template #{source} singular #{field} must be a non-blank string" if blank?(singular)
      values << singular.freeze
    end
    values.uniq
  end

  def blank?(value)
    !value.is_a?(String) || value.strip.empty?
  end
end
