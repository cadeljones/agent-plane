class CreateSessionStates < ActiveRecord::Migration[8.1]
  def change
    create_table :session_states do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :session_id, null: false
      t.string :state, null: false
      t.string :invocation_id
      t.text :reason
      t.datetime :created_at, null: false
    end

    add_index :session_states, %i[owner broker_id session_id id],
      name: "idx_session_states_scope_session_id"
    add_check_constraint :session_states,
      "state IN ('running', 'needs_input', 'needs_approval', 'finished', 'failed')",
      name: "session_states_state_allowed"
  end
end
