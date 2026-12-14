require "ipaddr"

class SandboxNetworkPolicy
  MODES = %w[none public allowlist].freeze
  NORMALIZED_KEYS = %w[allow_hosts allow_patterns allow_private deny_cidrs mode].freeze
  TEMPLATE_HASH_KEYS = %w[public private deny].freeze
  DNS_LABEL = /\A[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\z/
  CIDR_PREFIX = /\A(?:0|[1-9]\d{0,2})\z/
  FORBIDDEN_PRIVATE_CIDRS = %w[
    127.0.0.0/8
    0.0.0.0/8
    169.254.0.0/16
    ::1/128
    ::/128
    fe80::/10
    ::ffff:127.0.0.0/104
    ::ffff:0.0.0.0/104
    ::ffff:169.254.0.0/112
  ].map { |cidr| IPAddr.new(cidr) }.freeze

  DEFAULT_POLICY = {
    "mode" => "none",
    "allow_hosts" => [].freeze,
    "allow_patterns" => [].freeze,
    "allow_private" => [].freeze,
    "deny_cidrs" => [].freeze
  }.freeze

  def self.default
    DEFAULT_POLICY
  end

  def self.parse(raw)
    return default if raw.nil?

    normalized =
      case raw
      when String
        case raw
        when "none"
          default
        when "public"
          build(mode: "public")
        else
          raise ArgumentError, "Invalid network policy string: #{raw.inspect}"
        end
      when Array
        hosts, patterns = parse_host_entries(raw)
        if hosts.empty? && patterns.empty?
          default
        else
          build(mode: "allowlist", allow_hosts: hosts, allow_patterns: patterns)
        end
      when Hash
        parse_hash(raw)
      else
        raise ArgumentError, "Invalid network policy type: #{raw.class}"
      end

    validate!(normalized)
  end

  def self.validate!(policy)
    raise ArgumentError, "Network policy must be a mapping" unless policy.is_a?(Hash)
    unless policy.keys.sort == NORMALIZED_KEYS
      raise ArgumentError, "Network policy must have exact keys #{NORMALIZED_KEYS.join(", ")}"
    end

    mode = policy["mode"]
    raise ArgumentError, "Invalid network policy mode: #{mode.inspect}" unless MODES.include?(mode)

    allow_hosts = validate_string_array!(policy["allow_hosts"], "allow_hosts")
    allow_patterns = validate_string_array!(policy["allow_patterns"], "allow_patterns")
    allow_private = validate_string_array!(policy["allow_private"], "allow_private")
    deny_cidrs = validate_string_array!(policy["deny_cidrs"], "deny_cidrs")

    allow_hosts.each do |host|
      raise ArgumentError, "Invalid DNS hostname in allow_hosts: #{host.inspect}" unless valid_dns_host?(host)
    end

    allow_patterns.each do |pattern|
      raise ArgumentError, "Invalid wildcard pattern in allow_patterns: #{pattern.inspect}" unless valid_dns_pattern?(pattern)
    end

    allow_private.each do |cidr|
      parsed = parse_cidr(cidr)
      raise ArgumentError, "Invalid CIDR in allow_private: #{cidr.inspect}" unless parsed
      if forbidden_private_cidr?(parsed)
        raise ArgumentError, "Forbidden CIDR in allow_private: #{cidr.inspect}"
      end
    end

    deny_cidrs.each do |cidr|
      parsed = parse_cidr(cidr)
      raise ArgumentError, "Invalid CIDR in deny_cidrs: #{cidr.inspect}" unless parsed
    end

    if mode == "none" && (!allow_hosts.empty? || !allow_patterns.empty? || !allow_private.empty?)
      raise ArgumentError, "mode 'none' requires empty allow_hosts, allow_patterns, and allow_private"
    end

    if mode == "public" && (!allow_hosts.empty? || !allow_patterns.empty?)
      raise ArgumentError, "mode 'public' requires empty allow_hosts and allow_patterns"
    end

    policy
  end

  def self.valid_dns_host?(value)
    return false unless value.is_a?(String) && value.ascii_only? && value.bytesize.between?(1, 253)
    return false unless /\A[a-z0-9.-]+\z/.match?(value)

    labels = value.split(".", -1)
    return false if labels.any? { |label| !DNS_LABEL.match?(label) }
    return false if /\A\d+\z/.match?(labels.last)

    true
  end

  def self.valid_dns_pattern?(value)
    return false unless value.is_a?(String) && value.start_with?("*.")

    domain = value.delete_prefix("*.")
    return false unless domain.include?(".")

    valid_dns_host?(domain)
  end

  def self.parse_cidr(value)
    return nil unless value.is_a?(String) && value.ascii_only?

    parts = value.split("/", -1)
    return nil unless parts.length == 2

    addr_str, prefix_str = parts
    return nil if addr_str.empty? || addr_str.match?(/[\s%]/) || !CIDR_PREFIX.match?(prefix_str)

    ip = IPAddr.new(addr_str)
    prefix = prefix_str.to_i
    max_prefix = ip.ipv4? ? 32 : 128
    return nil unless prefix.between?(0, max_prefix)

    IPAddr.new("#{addr_str}/#{prefix}")
  rescue IPAddr::Error
    nil
  end

  def self.forbidden_private_cidr?(parsed_cidr)
    FORBIDDEN_PRIVATE_CIDRS.any? { |forbidden| cidrs_overlap?(parsed_cidr, forbidden) }
  end

  def self.cidrs_overlap?(a, b)
    return false unless a.ipv4? == b.ipv4?

    a.include?(b) || b.include?(a)
  end

  def self.parse_hash(raw)
    unknown = raw.keys.reject { |key| key.is_a?(String) && TEMPLATE_HASH_KEYS.include?(key) }
    unless unknown.empty?
      raise ArgumentError, "Unknown network policy keys: #{unknown.map(&:inspect).join(", ")}"
    end

    allow_private = parse_cidr_list(raw["private"], "private", forbid_reserved: true)
    deny_cidrs = parse_cidr_list(raw["deny"], "deny", forbid_reserved: false)

    raw_public = raw["public"]
    public_mode = :none
    allow_hosts = []
    allow_patterns = []

    case raw_public
    when nil, false, "none"
      public_mode = :none
    when true, "public"
      public_mode = :public
    when Array
      allow_hosts, allow_patterns = parse_host_entries(raw_public)
      public_mode = (allow_hosts.empty? && allow_patterns.empty?) ? :none : :allowlist
    else
      raise ArgumentError, "Invalid network policy public value: #{raw_public.inspect}"
    end

    mode =
      if public_mode == :public
        "public"
      elsif public_mode == :allowlist || !allow_private.empty?
        "allowlist"
      else
        "none"
      end

    build(
      mode: mode,
      allow_hosts: allow_hosts,
      allow_patterns: allow_patterns,
      allow_private: allow_private,
      deny_cidrs: deny_cidrs
    )
  end

  def self.parse_host_entries(entries)
    raise ArgumentError, "Host allowlist must be an array" unless entries.is_a?(Array)

    hosts = []
    patterns = []
    entries.each do |entry|
      raise ArgumentError, "Host allowlist entry must be a string: #{entry.inspect}" unless entry.is_a?(String)

      if entry.start_with?("*.")
        raise ArgumentError, "Invalid wildcard pattern: #{entry.inspect}" unless valid_dns_pattern?(entry)
        patterns << entry
      elsif entry.include?("*")
        raise ArgumentError, "Invalid wildcard pattern: #{entry.inspect}"
      else
        raise ArgumentError, "Invalid DNS hostname: #{entry.inspect}" unless valid_dns_host?(entry)
        hosts << entry
      end
    end

    [hosts.uniq, patterns.uniq]
  end

  def self.parse_cidr_list(raw, field_name, forbid_reserved:)
    return [] if raw.nil?
    raise ArgumentError, "Network policy #{field_name} must be an array" unless raw.is_a?(Array)

    raw.map do |entry|
      parsed = parse_cidr(entry)
      raise ArgumentError, "Invalid CIDR in #{field_name}: #{entry.inspect}" unless parsed
      if forbid_reserved && forbidden_private_cidr?(parsed)
        raise ArgumentError, "Forbidden CIDR in #{field_name}: #{entry.inspect}"
      end
      "#{parsed}/#{parsed.prefix}"
    end.uniq
  end

  def self.validate_string_array!(value, field_name)
    unless value.is_a?(Array) && value.all? { |item| item.is_a?(String) }
      raise ArgumentError, "Network policy #{field_name} must be an array of strings"
    end
    value
  end

  def self.build(mode:, allow_hosts: [], allow_patterns: [], allow_private: [], deny_cidrs: [])
    {
      "mode" => mode.dup.freeze,
      "allow_hosts" => allow_hosts.map { |s| s.dup.freeze }.freeze,
      "allow_patterns" => allow_patterns.map { |s| s.dup.freeze }.freeze,
      "allow_private" => allow_private.map { |s| s.dup.freeze }.freeze,
      "deny_cidrs" => deny_cidrs.map { |s| s.dup.freeze }.freeze
    }.freeze
  end

  private_class_method :parse_hash, :parse_host_entries, :parse_cidr_list, :validate_string_array!, :build
end
