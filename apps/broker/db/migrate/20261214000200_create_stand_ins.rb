class CreateStandIns < ActiveRecord::Migration[8.1]
  def change
    create_table :stand_ins do |t|
      t.string :token_digest, null: false, index: {unique: true}
      t.string :sandbox_id, null: false, index: true
      t.string :compartment, null: false, index: true
      t.string :env_var, null: false
      t.string :connection_name, null: false
      t.string :repository
      t.datetime :expires_at, null: false
      t.datetime :revoked_at
      t.timestamps
    end

    add_index :stand_ins, [:sandbox_id, :env_var]
  end
end
