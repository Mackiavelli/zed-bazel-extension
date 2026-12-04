package com.acme.orders;

import com.acme.platform.Money;
import java.util.List;

public class OrderService {
    public Money total(List<Money> lines) {
        Money sum = new Money(0, "EUR");
        for (Money line : lines) {
            sum = sum.plus(line);
        }
        return sum;
    }

    public long totalCents(List<Money> lines) {
        // getCents() only exists if Lombok ran on the platform library.
        return total(lines).getCents();
    }
}
