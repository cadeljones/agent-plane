require "test_helper"

class ConnectionTest < ActiveSupport::TestCase
  setup do
    Connection.delete_all
  end

  test "creates valid connections for all allowed kinds" do
    Connection::KINDS.each_with_index do |kind, idx|
      conn = Connection.create!(
        name: "acme-#{kind.tr("_", "-")}-#{idx}",
        compartment: "lab",
        kind: kind,
        service: "github",
        metadata: {"installation_id" => 100 + idx},
        secret: "super-secret-value-#{idx}"
      )

      assert conn.persisted?
      assert conn.active?
      refute conn.revoked?
      assert_equal Digest::SHA256.hexdigest("super-secret-value-#{idx}"), conn.secret_digest
      assert_equal({"installation_id" => 100 + idx}, conn.metadata)
    end
  end

  test "validates slug format and uniqueness of name" do
    Connection.create!(name: "acme-github", compartment: "lab", kind: "github_app", service: "github")

    duplicate = Connection.new(name: "acme-github", compartment: "other", kind: "github_app", service: "github")
    refute duplicate.valid?
    assert duplicate.errors.of_kind?(:name, :taken)

    ["", "Acme-GitHub", "acme_github", "-acme", "acme-", "acme--github", "acme github", "a" * 65].each do |bad_name|
      conn = Connection.new(name: bad_name, compartment: "lab", kind: "oauth", service: "linear")
      refute conn.valid?, "expected #{bad_name.inspect} to be invalid"
      assert_includes conn.errors.attribute_names, :name
    end
  end

  test "rejects invalid kinds and enforces database check constraint" do
    ["", "api_key", "personal_token", "OAUTH", "basic"].each do |bad_kind|
      conn = Connection.new(name: "bad-kind", compartment: "lab", kind: bad_kind, service: "sentry")
      refute conn.valid?, "expected kind #{bad_kind.inspect} to be invalid"
      assert_includes conn.errors.attribute_names, :kind
    end

    conn = Connection.new(name: "db-check-kind", compartment: "lab", kind: "personal_token", service: "sentry")
    assert_raises(ActiveRecord::StatementInvalid) do
      conn.save!(validate: false)
    end
  end

  test "requires compartment and valid service" do
    missing_compartment = Connection.new(name: "acme-sentry", compartment: "  ", kind: "static_token", service: "sentry")
    refute missing_compartment.valid?
    assert_includes missing_compartment.errors.attribute_names, :compartment

    missing_service = Connection.new(name: "acme-sentry", compartment: "lab", kind: "static_token", service: "")
    refute missing_service.valid?
    assert_includes missing_service.errors.attribute_names, :service

    bad_service = Connection.new(name: "acme-sentry", compartment: "lab", kind: "static_token", service: "Sentry API!")
    refute bad_service.valid?
    assert_includes bad_service.errors.attribute_names, :service
  end

  test "validates metadata is a JSON object and rejects invalid secret inputs" do
    bad_meta = Connection.new(name: "acme-linear", compartment: "lab", kind: "oauth", service: "linear")
    bad_meta.metadata = ["not", "a", "hash"]
    refute bad_meta.valid?
    assert_includes bad_meta.errors.attribute_names, :metadata_json

    bad_json = Connection.new(name: "acme-linear", compartment: "lab", kind: "oauth", service: "linear", metadata_json: "{broken")
    refute bad_json.valid?
    assert_includes bad_json.errors.attribute_names, :metadata_json

    empty_secret = Connection.new(name: "acme-linear", compartment: "lab", kind: "static_token", service: "linear")
    empty_secret.secret = ""
    refute empty_secret.valid?
    assert_includes empty_secret.errors.attribute_names, :secret_digest
  end

  test "active scope excludes revoked connections and revoke! is idempotent" do
    active = Connection.create!(name: "acme-active", compartment: "lab", kind: "oauth", service: "linear")
    revoked = Connection.create!(name: "acme-revoked", compartment: "lab", kind: "static_token", service: "sentry")

    revoked.revoke!
    first_revoked_at = revoked.revoked_at
    assert revoked.revoked?
    refute revoked.active?

    travel 10.seconds do
      revoked.revoke!
      assert_equal first_revoked_at, revoked.reload.revoked_at
    end

    assert_equal [active], Connection.active.to_a
  end

  test "resolve! enforces compartment isolation and fails closed when missing or revoked" do
    lab_conn = Connection.create!(name: "acme-github", compartment: "lab", kind: "github_app", service: "github")
    other_conn = Connection.create!(name: "other-github", compartment: "prod", kind: "github_app", service: "github")

    assert_equal lab_conn, Connection.resolve!(name: "acme-github", compartment: "lab")

    # Cross-compartment lookup fails closed
    assert_raises(Connection::NotFound) do
      Connection.resolve!(name: "acme-github", compartment: "prod")
    end
    assert_raises(Connection::NotFound) do
      Connection.resolve!(name: "other-github", compartment: "lab")
    end

    # Missing connection fails closed
    assert_raises(Connection::NotFound) do
      Connection.resolve!(name: "does-not-exist", compartment: "lab")
    end

    # Blank inputs fail closed
    assert_raises(Connection::NotFound) do
      Connection.resolve!(name: "", compartment: "lab")
    end
    assert_raises(Connection::NotFound) do
      Connection.resolve!(name: "acme-github", compartment: "")
    end

    # Revoked connection fails closed
    lab_conn.revoke!
    assert_raises(Connection::NotFound) do
      Connection.resolve!(name: "acme-github", compartment: "lab")
    end

    assert_equal other_conn, Connection.resolve!(name: "other-github", compartment: "prod")
  end

  test "serialization never exposes raw secrets or secret_digest" do
    raw_secret = "ghp_verySecretTokenValue1234567890"
    conn = Connection.create!(
      name: "acme-github",
      compartment: "lab",
      kind: "static_token",
      service: "github",
      metadata: {"org" => "acme"},
      secret: raw_secret
    )

    serialized = JSON.generate(conn.as_json)
    refute_includes serialized, raw_secret
    refute_includes serialized, conn.secret_digest
    refute_includes conn.to_api_hash.keys, "secret"
    refute_includes conn.to_api_hash.keys, "secret_digest"
    assert_equal true, conn.to_api_hash.fetch("secret_configured")
  end
end
