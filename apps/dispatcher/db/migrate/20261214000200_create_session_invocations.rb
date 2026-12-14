class CreateSessionInvocations < ActiveRecord::Migration[8.1]
  def change
    create_table :session_invocations do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :session_id, null: false
      t.string :invocation_id, null: false
      t.string :harness_id, null: false
      t.string :harness, null: false
      t.text :prompt, null: false
      t.string :model
      t.string :thinking_level
      t.text :attachments_json, null: false, default: "[]"
      t.string :status, null: false
      t.string :resumed_from
      t.datetime :cancelled_at
      t.datetime :completed_at
      t.timestamps
    end

    add_index :session_invocations, %i[owner broker_id session_id id]
    add_index :session_invocations, %i[broker_id invocation_id], unique: true
    add_check_constraint :session_invocations,
      "status IN ('running', 'needs_input', 'needs_approval', 'finished', 'cancelled', 'failed')",
      name: "session_invocations_status_allowed"
  end
end
