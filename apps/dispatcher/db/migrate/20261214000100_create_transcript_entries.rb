class CreateTranscriptEntries < ActiveRecord::Migration[8.1]
  def change
    create_table :transcript_entries do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :session_id, null: false
      t.integer :sequence, null: false
      t.string :kind, null: false
      t.text :payload_ciphertext, null: false
      t.datetime :created_at, null: false
    end

    add_index :transcript_entries, %i[owner broker_id session_id sequence], unique: true,
      name: "idx_transcript_entries_scope_session_seq"
    add_index :transcript_entries, %i[owner broker_id session_id created_at],
      name: "idx_transcript_entries_scope_session_created"
    add_check_constraint :transcript_entries, "sequence >= 0", name: "transcript_entries_sequence_non_negative"
  end
end
