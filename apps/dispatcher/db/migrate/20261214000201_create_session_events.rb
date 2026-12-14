class CreateSessionEvents < ActiveRecord::Migration[8.1]
  def change
    create_table :session_events do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :session_id, null: false
      t.string :invocation_id
      t.bigint :sequence, null: false
      t.string :event_type, null: false
      t.string :harness, null: false
      t.text :payload_json, null: false, default: "{}"
      t.timestamps
    end

    add_index :session_events, %i[broker_id session_id sequence], unique: true
    add_index :session_events, %i[owner broker_id session_id sequence]
    add_index :session_events, %i[broker_id session_id invocation_id sequence]
    add_check_constraint :session_events,
      "event_type IN ('text_delta', 'tool_call', 'tool_result', 'thread_title', 'state_change', 'invocation_complete', 'error')",
      name: "session_events_event_type_allowed"
    add_check_constraint :session_events,
      "sequence > 0",
      name: "session_events_sequence_positive"
  end
end
