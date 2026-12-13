namespace :broker do
  desc "Expire due compute leases without removing replay records"
  task expire_leases: :environment do
    puts "Expired #{SandboxLease.expire_due!} sandbox leases"
    puts "Expired #{HarnessLease.expire_due!} harness leases"
  end
end
