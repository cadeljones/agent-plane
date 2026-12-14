require "json"

class TranscriptEntry < ActiveRecord::Base
  KIND_PATTERN = /\A[a-z0-9_.-]{1,64}\z/
  CIPHER = "aes-256-gcm".freeze
  KEY_SALT = "dispatcher-transcript-v1".freeze
  PURPOSE = :transcript_payload

  class Conflict < StandardError; end
  class DecryptionError < StandardError; end

  validates :owner, :broker_id, :session_id, :kind, :payload_ciphertext, presence: true
  validates :sequence, numericality: {only_integer: true, greater_than_or_equal_to: 0}
  validates :kind, format: {with: KIND_PATTERN}

  before_update { raise ActiveRecord::ReadOnlyRecord, "Transcript entries are append-only" }
  before_destroy { raise ActiveRecord::ReadOnlyRecord, "Transcript entries are append-only" }

  def readonly?
    persisted?
  end

  def self.append!(owner:, broker_id:, session_id:, kind:, payload:, sequence: nil)
    ciphertext = encrypt_payload(payload)
    transaction do
      seq = sequence.nil? ? next_sequence_for(owner: owner, broker_id: broker_id, session_id: session_id) : sequence
      create!(
        owner: owner,
        broker_id: broker_id,
        session_id: session_id,
        sequence: seq,
        kind: kind,
        payload_ciphertext: ciphertext,
        created_at: Time.current
      )
    end
  rescue ActiveRecord::RecordNotUnique
    raise Conflict
  end

  def self.encrypt_payload(payload)
    encryptor.encrypt_and_sign(JSON.generate(payload), purpose: PURPOSE)
  end

  def self.decrypt_payload(ciphertext)
    plaintext = encryptor.decrypt_and_verify(ciphertext, purpose: PURPOSE)
    raise DecryptionError, "Invalid transcript ciphertext" unless plaintext.is_a?(String)

    JSON.parse(plaintext)
  rescue ActiveSupport::MessageEncryptor::InvalidMessage, ActiveSupport::MessageVerifier::InvalidSignature, JSON::ParserError
    raise DecryptionError, "Failed to decrypt transcript entry"
  end

  def self.encryptor
    secret = ENV["DISPATCHER_TRANSCRIPT_KEY"].presence ||
      ENV["SECRET_KEY_BASE"].presence ||
      Rails.application.secret_key_base
    raise ArgumentError, "Transcript encryption key is not configured" if secret.blank?

    key_len = ActiveSupport::MessageEncryptor.key_len(CIPHER)
    key = ActiveSupport::KeyGenerator.new(secret).generate_key(KEY_SALT, key_len)
    ActiveSupport::MessageEncryptor.new(key, cipher: CIPHER)
  end

  def self.next_sequence_for(owner:, broker_id:, session_id:)
    current = where(owner: owner, broker_id: broker_id, session_id: session_id).maximum(:sequence)
    current ? current + 1 : 0
  end
  private_class_method :next_sequence_for

  def decrypted_payload
    self.class.decrypt_payload(payload_ciphertext)
  end

  def as_api_json
    {
      "session_id" => session_id,
      "sequence" => sequence,
      "kind" => kind,
      "payload" => decrypted_payload,
      "created_at" => created_at.utc.iso8601(6)
    }
  end
end
