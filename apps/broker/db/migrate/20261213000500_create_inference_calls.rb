class CreateInferenceCalls < ActiveRecord::Migration[8.1]
  def change
    add_column :harness_leases, :inference_digest, :string
    add_column :harness_leases, :request_limit, :integer
    create_table :inference_calls do |t|
      t.string :session_id, null: false
      t.string :harness_id, null: false
      t.string :nonce, null: false
      t.string :ticket_digest, null: false, index: {unique: true}
      t.string :gateway_digest, null: false
      t.string :route, null: false
      t.string :model_id, null: false
      t.string :provider_digest, null: false
      t.integer :number, null: false
      t.integer :expires_at, null: false
      t.datetime :forwarded_at
      t.datetime :finished_at
      t.string :outcome
      t.integer :input_tokens
      t.integer :output_tokens
      t.timestamps
      t.index [:session_id, :number], unique: true
      t.index [:harness_id, :nonce], unique: true
    end
  end
end
