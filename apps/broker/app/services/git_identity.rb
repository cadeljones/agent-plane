class GitIdentity
  APP_SLUG = /\A[A-Za-z0-9][A-Za-z0-9._-]{0,127}\z/
  BOT_USER_ID = /\A\d{1,20}\z/

  def self.for_workspace(settings:, lease:)
    new(settings: settings, lease: lease).build
  end

  def self.co_author_for(harness:, model_id:)
    return nil if blank?(harness) || blank?(model_id)

    name = "#{model_id.strip} (#{harness.strip})"
    email = provider_noreply_email(model_id)
    return nil if name.bytesize > 256 || email.bytesize > 256 || invalid_chars?(name) || invalid_chars?(email)

    {"name" => name, "email" => email}
  end

  def self.provider_noreply_email(model_id)
    normalized = model_id.to_s.downcase
    if normalized.include?("anthropic") || normalized.include?("claude")
      "noreply@anthropic.com"
    elsif normalized.include?("openai") || normalized.match?(/(?:\A|\/)(?:gpt|codex|o[134])(?:\b|[-_.])/)
      "noreply@openai.com"
    elsif normalized.include?("google") || normalized.include?("gemini")
      "noreply@google.com"
    else
      "noreply@agent-plane.local"
    end
  end

  def self.blank?(value)
    !value.is_a?(String) || value.strip.empty?
  end

  def self.invalid_chars?(value)
    value.match?(/[<>\r\n\0]/)
  end

  def initialize(settings:, lease:)
    @settings = settings
    @lease = lease
  end

  def build
    result = {}

    author = resolve_author
    if author
      result["author"] = author
      committer = resolve_committer
      result["committer"] = committer if committer
    end

    co_author = resolve_co_author
    result["co_author"] = co_author if co_author

    result.empty? ? nil : result
  end

  private

  def resolve_author
    catalog = @settings.catalog
    return nil unless catalog

    resolved = resolve_catalog_project(catalog)
    return nil unless resolved&.git_author

    TemplateCatalog.parse_git_identity(resolved.git_author)
  rescue TemplateCatalog::Error
    nil
  end

  def resolve_catalog_project(catalog)
    catalog.resolve_project(project: @lease.project, repository: @lease.repository, visibility: "private")
  rescue TemplateCatalog::UnmatchedRepository
    catalog.resolve_project(project: @lease.project, repository: @lease.repository, visibility: "public")
  rescue TemplateCatalog::Error
    nil
  end

  def resolve_committer
    return nil if @lease.compartment.blank?

    candidates = Connection.active.for_compartment(@lease.compartment).where(kind: "github_app").order(:id).to_a
    connection = candidates.find { |conn| conn.service == "github" } || candidates.first
    return nil unless connection

    meta = connection.metadata
    if meta["git_committer"].is_a?(String) && !meta["git_committer"].strip.empty?
      return TemplateCatalog.parse_git_identity(meta["git_committer"])
    end

    slug = meta["app_slug"]&.to_s&.strip
    bot_user_id = meta["bot_user_id"]&.to_s&.strip
    if slug && bot_user_id && APP_SLUG.match?(slug) && BOT_USER_ID.match?(bot_user_id)
      return {
        "name" => "#{slug}[bot]",
        "email" => "#{bot_user_id}+#{slug}[bot]@users.noreply.github.com"
      }
    end

    nil
  rescue TemplateCatalog::InvalidCatalog
    nil
  end

  def resolve_co_author
    harness_lease = if @lease.bound_harness_id.present?
      HarnessLease.find_by(harness_id: @lease.bound_harness_id)
    elsif @lease.session_id.present?
      HarnessLease.where(session_id: @lease.session_id).order(id: :desc).first
    end
    return nil unless harness_lease

    self.class.co_author_for(harness: harness_lease.harness, model_id: harness_lease.model_id)
  end
end
