class CreateModelRoutes < ActiveRecord::Migration[8.1]
  def change
    create_table :model_routes do |t|
      t.string :name, null: false, index: {unique: true}
      t.string :compartment, null: false, index: true
      t.string :provider, null: false
      t.string :billing, null: false
      t.integer :priority, null: false, default: 100
      t.text :inference_policies_json
      t.text :allowed_harnesses_json
      t.string :secret_digest
      t.datetime :revoked_at
      t.timestamps
    end

    add_check_constraint :model_routes,
      "billing IN ('api_key', 'subscription')",
      name: "model_routes_billing_allowed"

    add_check_constraint :model_routes,
      "priority >= 0",
      name: "model_routes_priority_non_negative"
  end
end
