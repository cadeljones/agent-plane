namespace :broker do
  desc "Expire due sandbox leases without removing replay records"
  task expire_leases: :environment do
    puts "Expired #{SandboxLease.expire_due!} sandbox leases"
  end
end
